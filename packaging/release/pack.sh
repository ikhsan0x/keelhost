#!/usr/bin/env bash
# Packs a release from built files:
#
#   packaging/release/pack.sh DIST OUT
#
# DIST holds keelhost, keelhost-helper, keel, caddy and web/. OUT gets
#
#   keelhost-<version>-linux-<arch>.tar.gz   what a server installs
#   keelhost-<version>-linux-<arch>.cdx.json SBOM (also inside the archive)
#   SHA256SUMS                               checksums of both
#
# The archive has one directory, keelhost-<version>/, with bundle/ (DIST),
# packaging/ (installer, units, configs), docs/runbooks/ and the licenses.
# `keel update` of older versions relies on these names; see
# bins/keel/src/update.rs before changing them.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
dist=$(cd "${1:?usage: pack.sh DIST OUT}" && pwd)
mkdir -p "${2:?usage: pack.sh DIST OUT}"
out=$(cd "$2" && pwd)
cd "$root"

version=$(packaging/release/version.sh)
case $(uname -m) in
x86_64) arch=amd64 ;;
aarch64) arch=arm64 ;;
*)
	echo "error: no release name for $(uname -m)" >&2
	exit 1
	;;
esac
for f in keelhost keelhost-helper keel caddy web/200.html; do
	[[ -e $dist/$f ]] || {
		echo "error: $dist/$f is missing" >&2
		exit 1
	}
done
built=$("$dist/keel" version)
[[ $built == "$version" ]] || {
	echo "error: $dist/keel is version $built, Cargo.toml says $version" >&2
	exit 1
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
name=keelhost-$version-linux-$arch
top=$work/keelhost-$version
mkdir -p "$top/bundle"
cp "$dist/keelhost" "$dist/keelhost-helper" "$dist/keel" "$dist/caddy" "$top/bundle/"
cp -R "$dist/web" "$top/bundle/web"
cp LICENSE "$top/"

# Only files in Git, without what a server does not need.
git ls-files packaging docs/runbooks |
	grep -vE '^packaging/(release|cloud-init)/|\.test\.sh$|build-caddy\.sh$' |
	tar -cf - -T - | tar -xf - -C "$top"

cargo run --quiet --locked --package xtask -- third-party "$dist/caddy" "$top"
cp "$top/sbom.cdx.json" "$out/$name.cdx.json"

# The same input gives the same archive: fixed order, owner, modes and time.
chmod -R u=rwX,go=rX "$top"
chmod 755 "$top/bundle/"{keelhost,keelhost-helper,keel,caddy}
stamp=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}
tar -C "$work" --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$stamp" \
	-cf - "keelhost-$version" | gzip -9n >"$out/$name.tar.gz"

(cd "$out" && sha256sum "$name.tar.gz" "$name.cdx.json" >SHA256SUMS)
echo "packed $out/$name.tar.gz ($(du -h "$out/$name.tar.gz" | cut -f1))"
