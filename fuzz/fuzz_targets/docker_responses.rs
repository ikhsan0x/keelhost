//! The helper reads JSON from the Docker daemon: the pull progress stream,
//! image and container inspect output, the managed container list,
//! stats and the build output stream. A broken or hostile daemon answer
//! must never make it panic or pass a weakened container as verified.
#![no_main]

use keelhost_helper::docker::{
    built_image_id, parse_build_stream, parse_managed_list, parse_stats, parse_status,
    pull_stream_error, resolve_digest,
};
use kh_protocol::{AppName, ImageRef, OkDetail};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = pull_stream_error(data);
    // The build log goes into a response frame: it must stay bounded and
    // free of control characters whatever the daemon sends.
    let out = parse_build_stream(data);
    assert!(out.log.len() <= OkDetail::MAX_LOG_LINES);
    for line in &out.log {
        assert!(line.chars().count() <= OkDetail::MAX_LOG_LINE);
        assert!(!line.chars().any(char::is_control));
    }
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(data) {
        let _ = parse_status(&value);
        let _ = parse_stats(&value);
        let _ = parse_managed_list(&value);
        if let Ok(image) = ImageRef::parse("nginx:1.27") {
            let _ = resolve_digest(&value, &image);
        }
        if let Ok(app) = AppName::parse("blog") {
            let _ = built_image_id(&value, &app);
        }
    }
});
