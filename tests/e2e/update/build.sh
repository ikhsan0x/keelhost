#!/usr/bin/env bash
# Builds three signed test releases for run.sh, from a copy of this
# repository with a throwaway key:
#
#   tests/e2e/update/build.sh CADDY OUT
#
#   OUT/first    version 0.0.101
#   OUT/second   version 0.0.102
#   OUT/broken   version 0.0.103, whose panel exits right away
#
# CADDY is a binary from packaging/caddy/build-caddy.sh. The web UI must be
# built (apps/web/build) and its packages installed.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
caddy=$(realpath "${1:?usage: build.sh CADDY OUT}")
mkdir -p "${2:?usage: build.sh CADDY OUT}"
out=$(realpath "$2")
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/target}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
src=$work/src
mkdir "$src"
git -C "$root" ls-files -z | tar -C "$root" --null -T - -cf - | tar -C "$src" -xf -
ln -s "$root/node_modules" "$src/node_modules"
if [[ -d $root/apps/web/node_modules ]]; then ln -s "$root/apps/web/node_modules" "$src/apps/web/node_modules"; fi
# pack.sh lists files with git and dates them with the last commit.
git -C "$src" init -q
git -C "$src" add -A
git -C "$src" -c user.name=test -c user.email=test@invalid -c commit.gpgsign=false commit -qm test

ssh-keygen -q -t ed25519 -N '' -C test -f "$work/key"
printf 'keelhost-release namespaces="keelhost-release" %s\n' "$(cat "$work/key.pub")" \
	>"$src/packaging/release/release-keys"

release() { # release NAME VERSION PROGRAM...
	local name=$1 version=$2 dist=$work/dist
	shift 2
	(
		cd "$src"
		packaging/release/set-version.sh "$version"
		cargo build --release --locked "${@/#/-p}"
		mkdir -p "$dist"
		cp "$CARGO_TARGET_DIR/release/"{keelhost,keelhost-helper,keel} "$caddy" "$dist/"
		rm -rf "$dist/web"
		cp -R "$root/apps/web/build" "$dist/web"
		if [[ $name == broken ]]; then
			printf '#!/bin/sh\necho "this panel is broken on purpose" >&2\nexit 1\n' >"$dist/keelhost"
		fi
		rm -rf "${out:?}/$name"
		packaging/release/pack.sh "$dist" "$out/$name"
		KEELHOST_RELEASE_KEY=$(cat "$work/key") packaging/release/sign.sh "$out/$name"
	)
}
release first 0.0.101 keelhost keelhost-helper keel
release second 0.0.102 keelhost keelhost-helper keel
# Only keel has to know its version; the panel is replaced anyway.
release broken 0.0.103 keel
