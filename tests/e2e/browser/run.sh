#!/usr/bin/env bash
# Runs account.mjs against a panel started here, with an empty state
# directory and without the root helper, Docker or Caddy. Needs Google
# Chrome, Node, sqlite3 and:
#
#   cargo build -p keelhost -p keel
#   bun install && bun run build
#   npm ci --prefix tests/e2e/browser
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
bin=${BIN_DIR:-$root/target/debug}
port=${PORT:-8479}
work=$(mktemp -d)
panel=

cleanup() {
  if [ -n "$panel" ]; then
    kill "$panel" 2>/dev/null || true
    wait "$panel" 2>/dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

mkdir "$work/state"
(umask 077 && "$bin/keel" gen-master-key >"$work/master-key")
export KEELHOST_STATE_DIR="$work/state"
export KEELHOST_MASTER_KEY_FILE="$work/master-key"
export KEELHOST_WEB_DIR="$root/apps/web/build"
export KEELHOST_HELPER_SOCKET="$work/no-helper.sock"
export KEELHOST_LISTEN="127.0.0.1:$port"
"$bin/keelhost" >"$work/panel.log" 2>&1 &
panel=$!

for _ in $(seq 50); do
  curl -fs "http://localhost:$port/api/healthz" >/dev/null 2>&1 && break
  sleep 0.2
done

if ! PANEL_URL="http://localhost:$port" SETUP_TOKEN=$("$bin/keel" bootstrap-token 2>/dev/null) \
  KEEL="$bin/keel" STATE_DB="$work/state/state.db" node "$here/account.mjs"; then
  echo "--- panel log" >&2
  tail -50 "$work/panel.log" >&2
  exit 1
fi
