//! The helper reads JSON from the Docker daemon: the pull progress stream,
//! image and container inspect output. A broken or hostile daemon answer
//! must never make it panic or pass a weakened container as verified.
#![no_main]

use keelhost_helper::docker::{parse_status, pull_stream_error, resolve_digest};
use kh_protocol::ImageRef;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = pull_stream_error(data);
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(data) {
        let _ = parse_status(&value);
        if let Ok(image) = ImageRef::parse("nginx:1.27") {
            let _ = resolve_digest(&value, &image);
        }
    }
});
