#!/usr/bin/env bash
# Tests for changed-areas.sh. Run: scripts/ci/changed-areas.test.sh
set -euo pipefail

script="$(dirname "$0")/changed-areas.sh"
failed=0

# expect "<changed files, one per line>" "<areas that must be true>"
# Every area not listed must be false.
expect() {
  local files=$1 want=$2 got
  got=$(printf '%s\n' "$files" | "$script" 2>/dev/null | grep '=true$' | cut -d= -f1 | tr '\n' ' ' || true)
  got=${got% }
  if [ "$got" != "$want" ]; then
    printf 'FAIL: %s\n  want: [%s]\n  got:  [%s]\n' "${files//$'\n'/, }" "$want" "$got"
    failed=1
  fi
}

all="rust arch web browser shell deps code"

expect "" ""
expect "README.md" ""
expect $'docs/adr/0001-x.md\nLICENSE\nSECURITY.md' ""
expect "docs/runbooks/api.md" "rust"
expect $'.claude/settings.json\n.gitignore\n.github/CODEOWNERS' ""
expect "crates/kh-core/src/lib.rs" "rust arch code"
expect "bins/keel/src/main.rs" "rust arch browser code"
expect "migrations/state/0007_x.sql" "rust arch browser code"
expect "crates/kh-api/Cargo.toml" "rust arch browser deps code"
expect "Cargo.lock" "rust arch browser deps code"
expect "deny.toml" "deps code"
expect "crates/kh-api/src/security.rs" "rust arch web browser code"
expect "apps/web/src/routes/+page.svelte" "arch web browser code"
expect "apps/web/src/lib/api/openapi.json" "rust arch web browser code"
expect "apps/web/vite.config.ts" "web browser code"
expect "bun.lock" "web browser code"
expect "packaging/installer/install.sh" "shell code"
expect "packaging/installer/managed-paths" "rust shell code"
expect "tests/e2e/vultr/remote.sh" "shell code"
expect "tests/e2e/vultr/panel.mjs" "code"
expect "tests/e2e/browser/account.mjs" "browser code"
expect "tests/e2e/browser/run.sh" "browser shell code"
expect "tests/support/fake-firewall.sh" "rust shell code"
expect $'landing/content.mjs\nbrand/logo-mark.svg' "code"
expect "tests/security/helper_unit.rs" "rust code"
expect "packaging/systemd/keelhost.service" "rust code"
expect $'fuzz/fuzz_targets/helper_request.rs\nfuzz/Cargo.lock\nfuzz/Cargo.toml' "code"
expect "scripts/git-hooks/commit-msg" "code"
expect ".github/workflows/ci.yml" "$all"
expect "scripts/ci/changed-areas.sh" "$all"
expect "some-new-dir/file.txt" "$all"
expect $'README.md\napps/web/src/app.css\npackaging/caddy/build-caddy.sh' "arch web browser shell code"

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "changed-areas: all cases pass"
