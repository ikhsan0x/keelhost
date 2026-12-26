#!/usr/bin/env bash
# Sets the version everywhere it is written down:
#
#   packaging/release/set-version.sh 0.2.0
#
# Run it on a branch and commit the result; docs/runbooks/release.md has the
# rest of the steps.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
new=${1:?usage: set-version.sh X.Y.Z}
[[ $new =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || {
	echo "error: \"$new\" is not a version like 1.2.3" >&2
	exit 1
}
old=$(packaging/release/version.sh)
# Updating Cargo.lock below stays offline, so no dependency moves with it.
cargo fetch --quiet --locked

# replace FILE LINE-WITH-OLD: exactly one line must match.
replace() {
	local file=$1 line=$2
	[[ $(grep -cxF -- "$line" "$file") == 1 ]] || {
		echo "error: expected one line '$line' in $file" >&2
		exit 1
	}
	local escaped=${line//./\\.}
	sed -i "s|^$escaped\$|${line//"$old"/"$new"}|" "$file"
}
replace Cargo.toml "version = \"$old\""
replace apps/web/package.json "  \"version\": \"$old\","
replace bun.lock "      \"version\": \"$old\","
replace apps/web/src/lib/api/openapi.json "    \"version\": \"$old\""
replace landing/content.mjs "const version = \"$old\";"
replace README.md "v=$old"
cargo update --quiet --workspace --offline
[[ $(packaging/release/version.sh) == "$new" ]]
echo "$old -> $new"
