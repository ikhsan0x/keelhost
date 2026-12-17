//! Feeds arbitrary bytes to the helper's request decoder and, for anything
//! that decodes, to the helper's invariant checks. Neither may panic, and
//! a decoded request must survive an encode/decode round trip unchanged.
#![no_main]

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
    if let Operation::CaddyApplyRoute(args) = &req.op {
        let _ = invariants::check_apply_route(args, false);
        let _ = invariants::check_apply_route(args, true);
        let _ = invariants::dial_target(&args.app, &args.upstream);
    }
    let frame = encode_frame(&req).expect("a decoded request must re-encode");
    let again = decode_request(&frame[FRAME_HEADER_LEN..]).expect("round trip must decode");
    assert_eq!(again, req);
});
