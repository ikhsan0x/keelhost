# Fuzzing

Targets (cargo-fuzz, nightly):

- `helper_request`: frame length prefix, request decoding, helper invariants,
  encode/decode round trip.
- `caddy_http_response`: the helper's HTTP/1.1 response parser for the Caddy
  admin API.
- `docker_responses`: what the helper reads out of Docker's answers.
- `volume_archive`: the reader for volume archives that come back from a
  bucket, and the writer for what it accepted.

```bash
rustup toolchain install nightly
cargo install cargo-fuzz --locked
cd fuzz
cargo +nightly fuzz run helper_request -- -max_total_time=60
cargo +nightly fuzz run caddy_http_response -- -max_total_time=60
```

CI runs each target for 10 minutes daily (`.github/workflows/fuzz.yml`).
On stable, `kh-protocol` also has a proptest that feeds arbitrary bytes to the
decoder.
