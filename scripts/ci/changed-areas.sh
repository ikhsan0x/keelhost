#!/usr/bin/env bash
# Decides which CI jobs a pull request needs, from the files it changes.
#
# Reads changed paths (one per line, relative to the repository root) on
# stdin and prints one `area=true|false` line per area, in the format of
# $GITHUB_OUTPUT:
#
#   rust   cargo fmt, clippy and cargo test
#   arch   cargo xtask lint-arch (Rust crate graph and raw fetch( in apps/web)
#   web    web UI check, build, generated client and CSP check
#   browser  signing in and account security in Chrome (tests/e2e/browser)
#   shell  shellcheck and the installer's managed-paths test
#   deps   cargo deny and cargo audit
#   code   anything but documentation (semgrep)
#
# A path this script does not know runs everything, and so does a change
# to a workflow or to this script, so a new kind of file is never skipped
# by mistake. Keep this list in step with what each job reads: a Rust test
# that reads a file outside the Rust crates needs that file listed below.
set -euo pipefail

rust=false arch=false web=false browser=false shell=false deps=false code=false all=false

while IFS= read -r f; do
  [ -n "$f" ] || continue

  # Files that no check reads.
  case $f in
    # kh-api's tests compare its tables with the endpoints open to tokens.
    docs/runbooks/api.md)
      rust=true
      continue
      ;;
    docs/* | *.md | LICENSE | .gitignore | .code-review-graphignore | \
      .claude/* | .github/CODEOWNERS | .github/ISSUE_TEMPLATE/*)
      continue
      ;;
  esac
  code=true

  case $f in
    # CI itself, and the shared setup every job builds on.
    .github/workflows/* | .github/actions/* | scripts/ci/*)
      all=true
      ;;
    # Rust tests run these as stand-ins for system programs.
    tests/support/*.sh)
      rust=true shell=true
      ;;
    *.sh)
      shell=true
      ;;
    # Cargo manifests and the lock file change the dependency tree.
    Cargo.toml | Cargo.lock | */Cargo.toml)
      case $f in
        fuzz/*) ;; # own workspace, built only by the nightly fuzz workflow
        *) rust=true arch=true deps=true ;;
      esac
      ;;
    deny.toml)
      deps=true
      ;;
    rust-toolchain.toml | rustfmt.toml | clippy.toml | .cargo/* | \
      crates/* | bins/* | xtask/* | migrations/*)
      rust=true arch=true
      ;;
    # The kh-api contract test compares the handlers with this file, and
    # the web job generates the client from it.
    apps/web/src/lib/api/openapi.json)
      rust=true web=true arch=true
      ;;
    # lint-arch scans apps/web/src for raw fetch( calls.
    apps/web/src/*)
      web=true arch=true
      ;;
    apps/web/* | package.json | bun.lock)
      web=true
      ;;
    # tests/e2e/browser has its own area below; the Vultr end-to-end test
    # runs only by hand (e2e-vultr workflow).
    tests/e2e/*) ;;
    tests/*)
      rust=true
      ;;
    # Rust tests read packaging files (Caddy bootstrap, systemd units).
    packaging/*)
      rust=true
      ;;
    # Nightly fuzz workflow and the optional local commit-msg hook.
    fuzz/* | scripts/git-hooks/*) ;;
    # The landing page and the logo: static files that no job builds.
    brand/* | landing/*) ;;
    *)
      echo "unknown path, running every job: $f" >&2
      all=true
      ;;
  esac

  # Files that a second job reads as well.
  case $f in
    # check:csp in the web job reads the allowed style hash from here.
    crates/kh-api/src/security.rs) web=true ;;
    # managed-paths.test.sh in the shell job runs the installer dry.
    packaging/installer/*) shell=true ;;
  esac

  # What the browser test signs in through.
  case $f in
    crates/kh-api/* | crates/kh-secrets/* | crates/kh-store/* | migrations/* | \
      bins/keel/* | bins/keelhost/* | Cargo.toml | Cargo.lock | rust-toolchain.toml | \
      apps/web/* | package.json | bun.lock | tests/e2e/browser/* | tests/e2e/lib/*)
      browser=true
      ;;
  esac
done

if [ "$all" = true ]; then
  rust=true arch=true web=true browser=true shell=true deps=true code=true
fi

echo "rust=$rust"
echo "arch=$arch"
echo "web=$web"
echo "browser=$browser"
echo "shell=$shell"
echo "deps=$deps"
echo "code=$code"
