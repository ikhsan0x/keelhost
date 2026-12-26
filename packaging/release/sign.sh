#!/usr/bin/env bash
# Signs a packed release so that `keel update` accepts it:
#
#   KEELHOST_RELEASE_KEY='-----BEGIN OPENSSH...' packaging/release/sign.sh OUT
#
# Writes OUT/SHA256SUMS.sig, an SSH signature over OUT/SHA256SUMS, and
# checks it against packaging/release/release-keys, the same file that is
# built into keel. A key that is not listed there is refused, because
# servers would refuse the release too.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
out=${1:?usage: sign.sh OUT}
signer=keelhost-release

[[ -n ${KEELHOST_RELEASE_KEY:-} ]] || {
	echo "error: KEELHOST_RELEASE_KEY is empty. docs/runbooks/release.md says how to set it." >&2
	exit 1
}
grep -q "^$signer " "$here/release-keys" || {
	echo "error: packaging/release/release-keys lists no key yet; see docs/runbooks/release.md" >&2
	exit 1
}

umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# A pasted secret often lacks the final newline that ssh-keygen wants, and
# has Windows line endings, which it does not read.
printf '%s\n' "${KEELHOST_RELEASE_KEY//$'\r'/}" >"$work/key"
ssh-keygen -y -P '' -f "$work/key" >/dev/null 2>&1 || {
	echo "error: KEELHOST_RELEASE_KEY has a passphrase or is not a whole private key." >&2
	echo "docs/runbooks/release.md says how to remove the passphrase." >&2
	exit 1
}
rm -f "$out/SHA256SUMS.sig"
ssh-keygen -q -Y sign -f "$work/key" -n "$signer" "$out/SHA256SUMS"
chmod 644 "$out/SHA256SUMS.sig"

(cd "$out" && sha256sum --check --quiet SHA256SUMS)
ssh-keygen -Y verify -f "$here/release-keys" -I "$signer" -n "$signer" \
	-s "$out/SHA256SUMS.sig" <"$out/SHA256SUMS" || {
	rm -f "$out/SHA256SUMS.sig"
	echo "error: the key in KEELHOST_RELEASE_KEY is not in packaging/release/release-keys" >&2
	exit 1
}
