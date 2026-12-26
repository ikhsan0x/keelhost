#!/usr/bin/env bash
# Installs, updates and rolls back Keelhost for real on THIS machine, with
# the releases from build.sh:
#
#   sudo KEELHOST_E2E_DISPOSABLE=yes tests/e2e/update/run.sh OUT
#
# Only for a machine you will throw away (Ubuntu 24.04 or Debian 12 with
# systemd): it replaces the Docker configuration and leaves Keelhost
# installed. The release workflow runs it on a GitHub runner.
# Most functions run through check and refuse.
# shellcheck disable=SC2317
set -uo pipefail

releases=$(realpath "${1:?usage: run.sh OUT}")
[[ ${KEELHOST_E2E_DISPOSABLE:-} == yes ]] || {
	echo "error: this changes the whole machine; set KEELHOST_E2E_DISPOSABLE=yes on one you can throw away" >&2
	exit 2
}
((EUID == 0)) || {
	echo "error: run as root" >&2
	exit 2
}

failed=0
pass() { printf 'PASS  %s\n' "$*"; }
fail() {
	printf 'FAIL  %s\n' "$*"
	failed=1
}
check() { # check NAME COMMAND...
	local name=$1
	shift
	if "$@" >/dev/null 2>&1; then pass "$name"; else fail "$name"; fi
}
refuse() { # refuse NAME TEXT COMMAND...: must fail and say TEXT
	local name=$1 text=$2 out
	shift 2
	if out=$("$@" 2>&1); then
		fail "$name: it was accepted"
	elif grep -qF -- "$text" <<<"$out"; then
		pass "$name"
	else
		fail "$name: $(tail -3 <<<"$out" | tr '\n' ' ')"
	fi
}

panel_version() { curl -s --max-time 5 http://127.0.0.1:8470/api/healthz | jq -r .version; }
runs() { # runs VERSION: panel, helper and files are that version
	[[ $(panel_version) == "$1" && $(keel version) == "$1" ]] &&
		systemctl is-active --quiet keelhost keelhost-helper caddy docker keelhost-firewall
}
wait_runs() {
	local _
	for _ in $(seq 1 60); do
		runs "$1" && return 0
		sleep 1
	done
	return 1
}
# What must not change while the panel is updated.
apps() {
	docker inspect -f '{{.Id}} {{.State.StartedAt}} {{.State.Running}}' canary
	systemctl show -p MainPID caddy docker
}
state_db() { runuser -u keelhost -- sqlite3 /var/lib/keelhost/state.db "$1"; }

echo "== Install the first version"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -C "$work" -xzf "$releases"/first/keelhost-*.tar.gz
if ! "$work"/keelhost-0.0.101/packaging/installer/install.sh --yes >"$work/install.log" 2>&1; then
	tail -20 "$work/install.log"
	fail "install.sh of an unpacked release"
	exit 1
fi
pass "install.sh of an unpacked release"
check "the first version runs" wait_runs 0.0.101
check "keel is on the PATH" test "$(keel version)" = 0.0.101
# CANARY_TAR: a `docker save` of the image, for machines without a registry.
[[ -z ${CANARY_TAR:-} ]] || docker load -q -i "$CANARY_TAR" >/dev/null
docker run -d --name canary mirror.gcr.io/library/busybox:1.37 sleep 100000 >/dev/null || fail "canary container"
before=$(apps)

echo "== What must be refused"
cp -r "$releases/second" "$work/unsigned"
echo garbage >"$work/unsigned/SHA256SUMS.sig"
refuse "a release with a bad signature" "signature is not valid" keel update --from "$work/unsigned"
cp -r "$releases/second" "$work/changed"
for archive in "$work"/changed/*.tar.gz; do echo x >>"$archive"; done
refuse "a changed archive" "signed checksum" keel update --from "$work/changed"
cp -r "$releases/second" "$work/renamed"
sed -i 's/0\.0\.102/0.0.999/' "$work/renamed/SHA256SUMS"
refuse "changed checksums" "signature is not valid" keel update --from "$work/renamed"
refuse "a rollback with nothing to go back to" "no earlier version" keel update rollback --yes
check "still the first version" runs 0.0.101

echo "== Update"
looked=$(keel update --check --from "$releases/second" 2>&1)
if [[ $looked == *"0.0.102 is out"* ]]; then pass "--check names the new version"; else fail "--check: $looked"; fi
check "--check changed nothing" runs 0.0.101
if keel update --from "$releases/second"; then pass "keel update"; else fail "keel update"; fi
check "the second version runs" runs 0.0.102
if [[ $(apps) == "$before" ]]; then
	pass "app container, Docker and Caddy were not restarted"
else
	fail "something restarted: $before -> $(apps)"
fi
check "nothing is left of the download" test -z "$(find /var/lib/keelhost-releases -maxdepth 1 -name 'keel-update-*')"
check "the copies are closed to other users" test "$(stat -c %a:%U /var/lib/keelhost-releases)" = 700:root
refuse "the older version again" "not newer" keel update --from "$releases/first" --version 0.0.101

echo "== Go back by hand"
state_db "INSERT INTO settings (key, value) VALUES ('e2e', '\"made after the update\"')" || fail "write to state.db"
if keel update rollback --yes; then pass "keel update rollback"; else fail "keel update rollback"; fi
check "the first version runs again" runs 0.0.101
check "changes made since the update are kept" test "$(state_db "SELECT count(*) FROM settings WHERE key = 'e2e'")" = 1

echo "== Update with a lost connection"
setsid sh -c "exec keel update --from $releases/second" >/dev/null 2>&1 &
sleep 0.2
for _ in $(seq 1 100); do
	systemctl is-active --quiet keelhost-update && break
	sleep 0.1
done
pkill -HUP -x keel --oldest || fail "nothing to hang up"
refuse "a second update meanwhile" "an update is running" keel update --from "$releases/second"
check "the update finished on its own" wait_runs 0.0.102
for _ in $(seq 1 30); do
	systemctl is-active --quiet keelhost-update || break
	sleep 1
done

echo "== A version that does not start"
sums=$(find /usr/lib/keelhost /usr/share/keelhost /etc/systemd/system -type f -exec sha256sum {} + | sort)
if keel update --from "$releases/broken"; then
	fail "the broken version was accepted"
else
	pass "the broken version was refused"
fi
check "the second version runs again" runs 0.0.102
if [[ $(find /usr/lib/keelhost /usr/share/keelhost /etc/systemd/system -type f -exec sha256sum {} + | sort) == "$sums" ]]; then
	pass "every file is as before"
else
	fail "files differ after going back"
fi
if [[ $(apps) == "$before" ]]; then
	pass "app container, Docker and Caddy still run since the install"
else
	fail "something restarted: $before -> $(apps)"
fi
check "the panel's user still owns the databases" test -z "$(find /var/lib/keelhost ! -user keelhost)"
check "no update is pending" test ! -e /var/lib/keelhost-releases/update.pending

echo "== Uninstall"
check "uninstall" "$work"/keelhost-0.0.101/packaging/installer/install.sh --uninstall --purge --yes
check "nothing is left in /var/lib" test ! -e /var/lib/keelhost-releases -a ! -e /var/lib/keelhost
docker rm -f canary >/dev/null 2>&1

((failed == 0)) && echo "all passed"
exit "$failed"
