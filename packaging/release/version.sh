#!/usr/bin/env bash
# Prints the version in Cargo.toml. With a tag (v1.2.3) as argument it also
# checks that the tag names that version. Used by the release workflow.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml")
[[ $version =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || {
	echo "error: Cargo.toml has version \"$version\", not three numbers like 1.2.3" >&2
	exit 1
}
if (($#)) && [[ $1 != "v$version" ]]; then
	echo "error: the tag is $1, but Cargo.toml has version $version" >&2
	exit 1
fi
echo "$version"
