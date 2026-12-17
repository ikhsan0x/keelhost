## What changes

Before:

After:

## How

## Threat model questions

Answer these if the PR touches `keelhost-helper`, `kh-protocol`, `kh-policy`,
auth, secrets, networking or packaging. Otherwise write "n/a".

- [ ] Which trust boundary does this cross (browser → panel, panel → helper, app → host, server → Cloudflare/LLM)?
- [ ] What can a compromised panel do with this change that it could not do before?
- [ ] Can any input reach a shell, a free-form path, or `0.0.0.0`?
- [ ] Can a secret reach a log, the UI, an error message, or an LLM payload?
- [ ] Is there a regression test in `tests/security/` for the risky path?

## Checks

- [ ] `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo xtask lint-arch`
- [ ] ADR added or updated if this is an architecture decision
