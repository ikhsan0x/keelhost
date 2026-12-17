//! The helper parses HTTP responses from Caddy with its own small parser.
//! A hostile or broken peer on that socket must never make it panic.
#![no_main]

use keelhost_helper::http1::parse_response;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = parse_response(data);
});
