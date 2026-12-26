#!/usr/bin/env bash
# Checks that every file install.sh writes is listed in managed-paths, so
# `keel update` can put the old version back. It reads the installer's own
# dry run. Run: packaging/installer/managed-paths.test.sh
#
# Needs Ubuntu 24.04 or Debian 12, like the installer itself.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# An unpacked release with empty binaries.
mkdir -p "$work/release/bundle/web"
touch "$work/release/bundle/"{keelhost,keelhost-helper,keel,caddy,web/200.html}
cp -R "$here/.." "$work/release/packaging"

# The preflight stops when a program listens on port 80 or 443. That says
# nothing about the files, so the dry run sees no listeners.
mkdir "$work/bin"
printf '#!/bin/sh\n' >"$work/bin/ss"
chmod +x "$work/bin/ss"

# targets: the files a dry run says it writes, one per line.
targets() {
	awk '
		# write_file: "[dry-run] write PATH (mode 0644):"
		$1 == "[dry-run]" && $2 == "write" { print $3; next }
		$1 == "[dry-run]" && ($2 == "install" || $2 == "cp" || $2 == "ln" || $2 == "mv") {
			dest = $NF
			first = 0
			directory = 0
			for (i = 3; i < NF; i++) {
				if ($i == "-d") directory = 1
				# Options that take a value.
				else if ($i == "-m" || $i == "-o" || $i == "-g") i++
				else if ($i !~ /^-/ && !first) first = i
			}
			# Creating a directory leaves nothing to put back.
			if (directory) next
			if (dest !~ /\/$/) { print dest; next }
			for (i = first; i < NF; i++) { n = split($i, part, "/"); print dest part[n] }
		}
	' | sort -u
}

covered() {
	local path=$1 entry
	while IFS= read -r entry; do
		[[ $entry == /* ]] || continue
		[[ $path == "$entry" || $path == "$entry"/* ]] && return 0
	done <"$here/managed-paths"
	return 1
}

failed=0
check() { # check NAME: dry-run output on stdin
	local name=$1 path count=0
	while IFS= read -r path; do
		count=$((count + 1))
		covered "$path" || {
			echo "FAIL: $name writes $path, which is not in packaging/installer/managed-paths" >&2
			failed=1
		}
	done < <(targets)
	((count >= 15)) || {
		echo "FAIL: only $count files found in the dry run of $name; did its output change?" >&2
		failed=1
	}
	echo "$name: $count files checked"
}

for mode in "" --update; do
	# shellcheck disable=SC2086 # an empty mode is no argument
	if ! PATH="$work/bin:$PATH" "$work/release/packaging/installer/install.sh" --dry-run --yes $mode >"$work/out" 2>&1; then
		cat "$work/out" >&2
		echo "FAIL: install.sh --dry-run $mode" >&2
		exit 1
	fi
	check "install.sh $mode" <"$work/out"
done

# The parser itself: a file nobody listed must be caught.
if covered "$(printf '  [dry-run] install -m 0644 /src/new.conf /etc/new.d/\n' | targets)"; then
	echo "FAIL: an unlisted file was not noticed" >&2
	failed=1
fi

grep -vE '^(#|$|/[A-Za-z0-9._/-]*[A-Za-z0-9._-]$)' "$here/managed-paths" && {
	echo "FAIL: managed-paths has a line that is not a plain absolute path" >&2
	failed=1
}

((failed == 0)) && echo "managed-paths: ok"
exit "$failed"
