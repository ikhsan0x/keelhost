//! Feeds arbitrary bytes to the helper's request decoder and, for anything
//! that decodes, to the helper's invariant checks. Neither may panic, and
//! a decoded request must survive an encode/decode round trip unchanged.
#![no_main]

use keelhost_helper::config::DEFAULT_APP_PORT_RANGE as PORTS;
use keelhost_helper::firewall::ruleset;
use keelhost_helper::invariants;
use kh_protocol::{
    FRAME_HEADER_LEN, MAX_CHUNK_LEN, Operation, VolumePath, decode_chunk_len, decode_len,
    decode_request, encode_frame,
};
use libfuzzer_sys::fuzz_target;

/// A path that may be changed names something strictly below `data/`.
fn assert_stays_inside(path: &VolumePath) {
    let mut parts = std::path::Path::new(path.as_str()).components();
    assert!(parts.clone().next().is_some());
    assert!(parts.all(|c| matches!(c, std::path::Component::Normal(_))));
}

fuzz_target!(|data: &[u8]| {
    // Length prefix handling.
    if data.len() >= FRAME_HEADER_LEN {
        let mut header = [0u8; FRAME_HEADER_LEN];
        header.copy_from_slice(&data[..FRAME_HEADER_LEN]);
        let _ = decode_len(header);
        assert!(!matches!(decode_chunk_len(header), Ok(Some(len)) if len > MAX_CHUNK_LEN));
    }

    let Ok(req) = decode_request(data) else {
        return;
    };
    match &req.op {
        Operation::CaddyApplyRoute(args) => {
            let _ = invariants::check_apply_route(args, false, &PORTS);
            let _ = invariants::check_apply_route(args, true, &PORTS);
            let _ = invariants::dial_target(&args.app, &args.upstream);
        }
        Operation::DockerRunApp(args) => {
            if invariants::check_run_app(args, &PORTS).is_ok() {
                // Anything the invariants accept must build a hardened config.
                let source = args
                    .volume
                    .as_ref()
                    .map(|_| "/var/lib/keelhost-volumes/mnt/app/data");
                let cfg = keelhost_helper::docker::container_config(args, source);
                assert!(keelhost_helper::docker::verify_container(&cfg, args, source).is_ok());
            }
        }
        Operation::DockerRunTask(args) => {
            if invariants::check_run_task(args).is_ok() {
                let source = args
                    .volume
                    .as_ref()
                    .map(|_| "/var/lib/keelhost-volumes/mnt/app/data");
                let cfg = keelhost_helper::task::container_config(args, source);
                assert!(keelhost_helper::task::verify_container(&cfg, args, source).is_ok());
                assert_eq!(cfg["HostConfig"]["PortBindings"], serde_json::json!({}));
            }
        }
        Operation::DockerPullImage(args) => {
            let _ = invariants::check_pull(&args.image);
        }
        Operation::CaddySetPublicApi(args) => {
            if invariants::check_public_api(args).is_ok()
                && let Some(host) = &args.host
            {
                // Whatever the name, it leads to the same few requests.
                let route = keelhost_helper::public_api::route_json(host);
                let inner = &route["handle"][0]["routes"];
                assert_eq!(inner[0]["handle"][1]["upstreams"][0]["dial"], "127.0.0.1:8471");
                assert_eq!(inner[1]["handle"][0]["status_code"], 404);
            }
        }
        Operation::CaddyRemoveRoute(args) | Operation::DockerEnsureNetwork(args) => {
            let _ = invariants::check_app(&args.app);
        }
        Operation::DockerRemoveAppContainer(args)
        | Operation::DockerAppStatus(args)
        | Operation::DockerStopApp(args)
        | Operation::DockerStartApp(args) => {
            let _ = invariants::check_app(&args.app);
            let _ = invariants::check_deployment(args.deployment);
        }
        Operation::DockerAppLogs(args) => {
            let _ = invariants::check_read_logs(args);
        }
        Operation::DockerBuildImage(args) => {
            if invariants::check_build(args).is_ok() {
                // The query is fixed by the helper; it must always build.
                let q = keelhost_helper::docker::build_query(args);
                assert!(q.starts_with("/build?t=keelhost.invalid%2F"));
                assert!(!q.contains("networkmode=host"));
            }
        }
        Operation::VolumeExport(args) => {
            let _ = invariants::check_transfer(&args.app);
        }
        Operation::VolumeImport(args) => {
            let _ = invariants::check_transfer(&args.app);
        }
        Operation::DatabaseRun(args) => {
            if invariants::check_run_database(args).is_ok() {
                let storage = keelhost_helper::database::Storage {
                    source: "/var/lib/keelhost-volumes/mnt/app.db/data",
                    size_mib: 1024,
                };
                let cfg = keelhost_helper::database::container_config(args, storage).unwrap();
                assert!(keelhost_helper::database::verify_container(&cfg, args, storage).is_ok());
                assert_eq!(cfg["HostConfig"]["PortBindings"], serde_json::json!({}));
            }
        }
        Operation::CacheRun(args) => {
            if invariants::check_run_cache(args).is_ok() {
                let cfg = keelhost_helper::cache::container_config(args).unwrap();
                assert!(keelhost_helper::cache::verify_container(&cfg, args).is_ok());
                assert_eq!(cfg["HostConfig"]["PortBindings"], serde_json::json!({}));
                // Nothing of the request but its memory limit is in the command.
                assert!(!cfg["Cmd"].to_string().contains(args.password.expose()));
            }
        }
        Operation::DatabaseStatus(args)
        | Operation::CacheStatus(args)
        | Operation::CacheRemove(args)
        | Operation::DatabaseRemove(args)
        | Operation::DatabaseDump(args) => {
            let _ = invariants::check_app(&args.app);
        }
        Operation::DatabaseReadDump(args) => {
            let _ = invariants::check_read_dump(args);
        }
        Operation::VolumeEnsure(args) | Operation::VolumeGrow(args) => {
            let _ = invariants::check_ensure_volume(args);
        }
        Operation::VolumeDestroy(args) => {
            if invariants::check_destroy_volume(args).is_ok() {
                // It names exactly one image, directly in the image directory.
                let id = keelhost_helper::volume::VolumeId::new(&args.app, args.kind);
                let p = keelhost_helper::volume::paths(std::path::Path::new("/v"), &id);
                assert_eq!(p.image.parent(), Some(std::path::Path::new("/v/images")));
                assert_eq!(p.mount.parent(), Some(std::path::Path::new("/v/mnt")));
            }
        }
        Operation::DockerCleanImages(args) => {
            if invariants::check_clean_images(args).is_ok() {
                // What a container uses stays, whatever is asked for.
                let image = serde_json::json!({ "Id": "sha256:1", "RepoTags": [], "RepoDigests":
                    args.drop.iter().map(|i| i.as_str()).collect::<Vec<_>>() });
                let usage = serde_json::json!({ "Images": [image] });
                let in_use = std::collections::BTreeSet::from(["sha256:1".to_owned()]);
                assert!(keelhost_helper::images::unwanted(&usage, &in_use, args).is_empty());
            }
        }
        Operation::VolumeListDir(args) => {
            let _ = invariants::check_list_dir(args);
        }
        Operation::VolumeReadFile(args) => {
            let _ = invariants::check_file(&args.app, &args.path);
        }
        Operation::VolumeWriteFile(args) => {
            if invariants::check_write_file(args).is_ok() {
                assert_stays_inside(&args.path);
            }
        }
        Operation::VolumeMakeDir(args) => {
            let _ = invariants::check_file(&args.app, &args.path);
        }
        Operation::VolumeRename(args) => {
            if invariants::check_rename(args).is_ok() {
                assert_stays_inside(&args.from);
                assert_stays_inside(&args.to);
            }
        }
        Operation::VolumeRemove(args) => {
            if invariants::check_file(&args.app, &args.path).is_ok() {
                assert_stays_inside(&args.path);
            }
        }
        Operation::FirewallApply(args) => {
            if invariants::check_firewall(&args.rules, &PORTS).is_ok() {
                // Whatever is accepted, SSH comes first and the script holds
                // nothing but the characters of ports and addresses.
                let script = ruleset::build(&args.rules, &[22]).text;
                let ssh = script.find("tcp dport { 22 } accept").unwrap();
                assert!(script.find("@blocked").is_none_or(|at| at > ssh));
                assert!(script.contains("policy drop;"));
                assert!(script.bytes().all(|b| {
                    b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || b" \t\n{}.,:;/-_@\"".contains(&b)
                }));
                assert_eq!(
                    script.matches(['{', '}']).count(),
                    2 * script.matches('{').count()
                );
            }
        }
        Operation::Ping
        | Operation::DockerStats
        | Operation::VolumeList
        | Operation::FirewallStatus
        | Operation::FirewallConfirm(_)
        | Operation::FirewallRevert(_)
        | Operation::SshGuardStatus
        | Operation::SshGuardSet(_) => {}
        Operation::SshGuardRelease(args) => {
            if invariants::check_ssh_release(&args.net).is_ok() {
                assert!(args.net.prefix() >= 32);
            }
        }
    }
    let frame = encode_frame(&req).expect("a decoded request must re-encode");
    let again = decode_request(&frame[FRAME_HEADER_LEN..]).expect("round trip must decode");
    assert_eq!(again, req);
});
