//! The helper reads JSON from the Docker daemon: the pull progress stream,
//! image and container inspect output, the managed container list,
//! stats, the build output stream and container logs. A broken or hostile daemon answer
//! must never make it panic or pass a weakened container as verified.
#![no_main]

use keelhost_helper::database::split_output;
use keelhost_helper::docker::{
    built_image_id, parse_build_stream, parse_managed_list, parse_stats, parse_status,
    pull_stream_error, resolve_digest,
};
use keelhost_helper::lifecycle::bind_sources;
use keelhost_helper::logs::{MAX_ANSWER_BYTES, Redactor, answer, parse_log_stream};
use keelhost_helper::task::parse_task_list;
use kh_protocol::{AppName, ImageRef, LogLine, OkDetail};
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
    // Log lines are app output: bounded, clean, and without the secret.
    let env = serde_json::json!({"Config": {"Env": ["TOKEN=hunter22"]}});
    let (lines, _) = answer(&parse_log_stream(data), &Redactor::from_inspect(&env));
    assert!(serde_json::to_string(&lines).unwrap().len() <= MAX_ANSWER_BYTES + 2);
    for line in &lines {
        assert!(line.at.len() <= LogLine::MAX_AT);
        assert!(line.text.chars().count() <= LogLine::MAX_TEXT);
        assert!(!line.text.contains("hunter22"));
        assert!(!line.text.chars().any(|c| c.is_control() && c != '\t'));
    }
    // A database dump: never more output than the stream held.
    let mut out = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    if let Ok(errors) = split_output(&mut &data[..], &mut out, deadline) {
        assert!(out.len() <= data.len());
        assert!(!errors.chars().any(char::is_control));
    }
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(data) {
        let _ = parse_status(&value);
        let _ = parse_stats(&value);
        let _ = bind_sources(&value);
        let _ = Redactor::from_inspect(&value);
        let _ = parse_managed_list(&value);
        for name in parse_task_list(&value) {
            assert!(name.starts_with("kh-task-"));
        }
        if let Ok(image) = ImageRef::parse("nginx:1.27") {
            let _ = resolve_digest(&value, &image);
        }
        if let Ok(app) = AppName::parse("blog") {
            let _ = built_image_id(&value, &app);
        }
    }
});
