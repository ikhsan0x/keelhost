//! Feeds arbitrary bytes to the helper's request decoder and, for anything
//! that decodes, to the helper's invariant checks. Neither may panic, and
//! a decoded request must survive an encode/decode round trip unchanged.
#![no_main]

use keelhost_helper::config::DEFAULT_APP_PORT_RANGE as PORTS;
use keelhost_helper::invariants;
use kh_protocol::{FRAME_HEADER_LEN, Operation, decode_len, decode_request, encode_frame};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Length prefix handling.
    if data.len() >= FRAME_HEADER_LEN {
        let mut header = [0u8; FRAME_HEADER_LEN];
        header.copy_from_slice(&data[..FRAME_HEADER_LEN]);
        let _ = decode_len(header);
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
        Operation::DockerPullImage(args) => {
            let _ = invariants::check_pull(&args.image);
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
        Operation::VolumeEnsure(args) => {
            let _ = invariants::check_ensure_volume(args);
        }
        Operation::Ping | Operation::DockerStats | Operation::VolumeList => {}
    }
    let frame = encode_frame(&req).expect("a decoded request must re-encode");
    let again = decode_request(&frame[FRAME_HEADER_LEN..]).expect("round trip must decode");
    assert_eq!(again, req);
});
