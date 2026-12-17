#!/usr/bin/env bash
# Builds Caddy with the Cloudflare DNS-01 module using xcaddy.
# Versions are pinned here and bumped deliberately (checked 2026-12-17).
set -euo pipefail

CADDY_VERSION="v2.11.9"
XCADDY_VERSION="v0.4.7"
CLOUDFLARE_DNS_VERSION="v0.2.4"
OUT_DIR="${1:-dist}"

mkdir -p "$OUT_DIR"
go install "github.com/caddyserver/xcaddy/cmd/xcaddy@${XCADDY_VERSION}"
"$(go env GOPATH)/bin/xcaddy" build "$CADDY_VERSION" \
  --with "github.com/caddy-dns/cloudflare@${CLOUDFLARE_DNS_VERSION}" \
  --output "$OUT_DIR/caddy"
grep -qx 'dns.providers.cloudflare' <<<"$("$OUT_DIR/caddy" list-modules)"
echo "built $OUT_DIR/caddy ($CADDY_VERSION + caddy-dns/cloudflare $CLOUDFLARE_DNS_VERSION)"
