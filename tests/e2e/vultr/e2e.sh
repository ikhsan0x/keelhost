#!/usr/bin/env bash
# Runner side of the real-server test (docs/runbooks/e2e-vultr.md). Each
# subcommand is one workflow step; they share state through $E2E_DIR.
#
#   e2e.sh keygen                 per-run SSH key
#   e2e.sh bootstrap IP           wait for SSH, add the sudo user "e2e", record image facts
#   e2e.sh upload BUNDLE.tar.gz   copy the bundle and the test scripts
#   e2e.sh install                installer --dry-run, then install --harden-ssh and confirm
#   e2e.sh server                 checks on the server (remote.sh server)
#   e2e.sh network                port scan, Caddy fallback, SSH login methods from outside
#   e2e.sh firewall               the host firewall without ufw, from outside
#   e2e.sh panel                  browser test of the panel over an SSH tunnel (panel.mjs)
#   e2e.sh ssh-timer              unconfirmed hardening is rolled back by the timer
#   e2e.sh reboot                 unconfirmed hardening is undone at boot; everything comes back
#   e2e.sh backup                 optional: backup and restore against E2E_S3_* secrets
#   e2e.sh logs                   fetch journals into $E2E_DIR/logs.tar.gz
#   e2e.sh rate-limit             15 quick SSH connections: some must be dropped
#   e2e.sh uninstall              uninstaller keeps data
#   e2e.sh summary                writes the result table; fails if any check failed
#
# A failed check is recorded and the next step still runs; a step exits
# non-zero only when the server cannot be reached at all.

# Commands sent over SSH are built on this side on purpose.
# shellcheck disable=SC2029
set -uo pipefail

export E2E_DIR=${E2E_DIR:?E2E_DIR is not set}
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
RESULTS=$E2E_DIR/results.tsv
KEY=$E2E_DIR/id_ed25519
USER_NAME=e2e
REMOTE_DIR=/home/$USER_NAME/keelhost

mkdir -p "$E2E_DIR"
touch "$RESULTS"

record() { # record STATUS NAME DETAIL (colour codes and tabs removed)
	local detail=${3:-}
	detail=$(sed 's/\x1b\[[0-9;]*m//g; s/\t/ /g' <<<"$detail")
	printf '%s\t%s\t%s\n' "$1" "$2" "$detail" >>"$RESULTS"
	printf '  %s\t%s\t%s\n' "$1" "$2" "$detail"
}
die() {
	printf 'error: %s\n' "$*" >&2
	record FAIL "${STEP:-e2e}" "$*"
	exit 1
}
host_ip() { cat "$E2E_DIR/ip"; }

SSH_BASE=(-i "$KEY" -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=15
	-o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=$E2E_DIR/known_hosts"
	-o ServerAliveInterval=15 -o ServerAliveCountMax=8 -o LogLevel=ERROR)
# One shared connection, so the server's SSH rate limit never sees the
# test's own commands as a flood.
SSH_MUX=(-o ControlMaster=auto -o "ControlPath=$E2E_DIR/cm-%r@%h" -o ControlPersist=60m)
SSH_FRESH=(-o ControlMaster=no -o ControlPath=none)

on() { ssh "${SSH_BASE[@]}" "${SSH_MUX[@]}" "$USER_NAME@$(host_ip)" "$@"; }
on_fresh() { ssh "${SSH_BASE[@]}" "${SSH_FRESH[@]}" "$USER_NAME@$(host_ip)" "$@"; }
remote() { on sudo "$REMOTE_DIR/tests/e2e/vultr/remote.sh" "$@"; }
mux() { ssh "${SSH_BASE[@]}" "${SSH_MUX[@]}" -O "$@" "$USER_NAME@$(host_ip)"; }

# collect: reads remote output, keeps RESULT lines, logs the rest.
collect() {
	local line
	while IFS= read -r line; do
		if [[ $line == RESULT$'\t'* ]]; then
			printf '%s\n' "${line#RESULT$'\t'}" >>"$RESULTS"
			printf '  %s\n' "${line#RESULT$'\t'}"
		else
			printf '%s\n' "$line"
		fi
	done
}

wait_ssh() { # wait_ssh USER TRIES: fresh connections, at most 6 a minute
	local user=$1 tries=$2 i
	for i in $(seq 1 "$tries"); do
		if ssh "${SSH_BASE[@]}" "${SSH_FRESH[@]}" "$user@$(host_ip)" true 2>/dev/null; then
			return 0
		fi
		echo "waiting for SSH as $user ($i/$tries)"
		sleep 10
	done
	return 1
}

# methods USER: the login methods the server offers, from a refused login.
methods() {
	local out
	out=$(ssh -o BatchMode=yes -o PubkeyAuthentication=no -o IdentitiesOnly=yes -o IdentityFile=/dev/null \
		-o ConnectTimeout=15 -o StrictHostKeyChecking=accept-new -o "UserKnownHostsFile=$E2E_DIR/known_hosts" \
		"${SSH_FRESH[@]}" "$1@$(host_ip)" true 2>&1)
	grep -o 'Permission denied ([^)]*)' <<<"$out" | head -1 || printf 'unexpected: %s' "$(head -c 200 <<<"$out")"
}

keygen() {
	mkdir -p "$E2E_DIR"
	chmod 700 "$E2E_DIR"
	ssh-keygen -q -t ed25519 -N '' -C "keelhost-e2e-${GITHUB_RUN_ID:-local}" -f "$KEY"
}

bootstrap() {
	printf '%s\n' "$1" >"$E2E_DIR/ip"
	wait_ssh root 60 || die "root SSH did not come up in 10 minutes"
	# cloud-init may still hold the apt lock; the installer needs it.
	ssh "${SSH_BASE[@]}" "${SSH_FRESH[@]}" "root@$(host_ip)" "cloud-init status --wait >/dev/null 2>&1 || true
		set -e
		id $USER_NAME >/dev/null 2>&1 || useradd -m -s /bin/bash -G sudo $USER_NAME
		echo '$USER_NAME ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/90-$USER_NAME
		chmod 440 /etc/sudoers.d/90-$USER_NAME
		install -d -m 700 -o $USER_NAME -g $USER_NAME /home/$USER_NAME/.ssh
		install -m 600 -o $USER_NAME -g $USER_NAME /root/.ssh/authorized_keys /home/$USER_NAME/.ssh/authorized_keys" ||
		die "could not create the $USER_NAME user"
	on true || die "SSH as $USER_NAME failed"
	record INFO "login methods before install" "$(methods root)"
}

upload() {
	local bundle=$1 repo
	repo=$(cd "$HERE/../../.." && pwd)
	on "rm -rf $REMOTE_DIR && mkdir -p $REMOTE_DIR" || die "mkdir failed"
	tar -C "$repo" -czf - packaging tests/e2e/vultr | on "tar -C $REMOTE_DIR -xzf -" || die "copy of packaging failed"
	if ! { on "mkdir -p $REMOTE_DIR/dist" && on "tar -C $REMOTE_DIR/dist -xzf -" <"$bundle"; }; then
		die "copy of the bundle failed"
	fi
	remote facts | collect
}

install() {
	local log=$E2E_DIR/install.log rc
	on "cd $REMOTE_DIR && sudo packaging/installer/install.sh --bundle dist --dry-run" >"$E2E_DIR/install-dry-run.log" 2>&1
	rc=$?
	if ((rc == 0)); then record PASS "installer --dry-run" "exit 0"; else record FAIL "installer --dry-run" "exit $rc"; fi
	on "cd $REMOTE_DIR && sudo packaging/installer/install.sh --bundle dist --yes --harden-ssh" 2>&1 | tee "$log"
	rc=${PIPESTATUS[0]}
	if ((rc == 0)); then
		record PASS "installer" "exit 0, $(sed 's/\x1b\[[0-9;]*m//g' "$log" | grep -c '^==>') steps"
	else
		record FAIL "installer" "exit $rc: $(tail -2 "$log" | tr '\n' ' ')"
		return 0
	fi
	# The setup token in the log is useless once the server is gone, but it
	# is masked anyway.
	local token
	token=$(grep -A1 'use this setup token' "$log" | tail -1 | tr -d ' ')
	if [[ -n $token ]]; then
		echo "::add-mask::$token"
		local text
		text=$(<"$log")
		printf '%s\n' "${text//"$token"/<setup token>}" >"$log"
	fi

	# keel ssh confirm must refuse the session that was open during harden,
	# and accept a new login.
	if on sudo keel ssh confirm >/dev/null 2>&1; then
		record FAIL "ssh confirm refuses the old session" "it was accepted over the connection that existed before harden"
	else
		record PASS "ssh confirm refuses the old session" "refused"
	fi
	if on_fresh sudo keel ssh confirm; then
		record PASS "ssh confirm from a new login" "accepted"
	else
		record FAIL "ssh confirm from a new login" "refused"
	fi
	sleep 2
	local state
	state=$(remote ssh-state)
	if [[ $state == hardened ]]; then
		record PASS "ssh hardened after confirm" "10-keelhost.conf in place"
	else
		record FAIL "ssh hardened after confirm" "$state"
	fi
}

server() {
	remote server | collect
}

network() {
	local host
	host=$(host_ip)
	# Ports open from outside: only 22, 80 and 443.
	local open
	open=$(nmap -Pn -sT -T4 --max-retries 1 -p 1-10000 -oG - "$host" 2>/dev/null |
		grep -o '[0-9]*/open' | cut -d/ -f1 | sort -n | tr '\n' ' ')
	if [[ $open == "22 80 443 " ]]; then
		record PASS "port scan: only 22 80 443 open" "$open"
	else
		record FAIL "port scan: only 22 80 443 open" "open: ${open:-none}"
	fi
	# Caddy answers unknown hosts with 404 (fallback route).
	local code
	code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 15 -H 'Host: unknown.invalid' "http://$host/")
	if [[ $code == 404 ]]; then
		record PASS "caddy fallback 404" "http://$host/ -> $code"
	else
		record FAIL "caddy fallback 404" "http://$host/ -> $code"
	fi
	# SSH from outside after hardening: keys only, no root.
	local m
	m=$(methods "$USER_NAME")
	if [[ $m == 'Permission denied (publickey)' ]]; then
		record PASS "ssh offers keys only" "$m"
	else
		record FAIL "ssh offers keys only" "$m"
	fi
	if ssh "${SSH_BASE[@]}" "${SSH_FRESH[@]}" "root@$host" true 2>/dev/null; then
		record FAIL "root login refused" "root logged in with the key"
	else
		record PASS "root login refused" "root key login refused (--root-login no)"
	fi
}

# The host firewall alone, without ufw: a program that listens on a public
# address is reachable before and closed after, and SSH keeps working.
firewall() {
	local host port=9876
	host=$(host_ip)
	remote firewall-prepare "$port" | collect
	if nc -z -w 5 "$host" "$port"; then
		record INFO "test port before the firewall" "$port open"
	else
		record WARN "test port before the firewall" "$port did not answer; the next check may pass for the wrong reason"
	fi
	if on sudo keel firewall on >"$E2E_DIR/firewall.log" 2>&1; then
		record PASS "keel firewall on" "$(tail -1 "$E2E_DIR/firewall.log")"
	else
		record FAIL "keel firewall on" "$(tail -1 "$E2E_DIR/firewall.log")"
	fi
	if nc -z -w 5 "$host" "$port"; then
		record FAIL "firewall closes other ports" "$port still open"
	else
		record PASS "firewall closes other ports" "$port closed"
	fi
	if on_fresh true && nc -z -w 5 "$host" 80 && nc -z -w 5 "$host" 443; then
		record PASS "firewall keeps SSH, 80 and 443 open" "new SSH login works"
	else
		record FAIL "firewall keeps SSH, 80 and 443 open" "SSH, 80 or 443 did not answer"
	fi
}

panel() {
	local token
	if ! { on true && mux forward -L 8470:127.0.0.1:8470; }; then
		die "could not open the tunnel to the panel"
	fi
	token=$(on sudo -u keelhost keel bootstrap-token 2>/dev/null | tail -1 | tr -d '[:space:]')
	[[ -n $token ]] || die "keel bootstrap-token printed nothing"
	echo "::add-mask::$token"
	PANEL_URL=http://localhost:8470 SETUP_TOKEN=$token SERVER_IP=$(host_ip) SERVER_IP6=$(cat "$E2E_DIR/ip6" 2>/dev/null || true) \
		SHOTS_DIR="$E2E_DIR/screenshots" E2E_GIT_URL=${E2E_GIT_URL:-} E2E_STATIC_URL=${E2E_STATIC_URL:-} \
		node "$HERE/panel.mjs" 2>&1 | collect
	remote apps e2e-image e2e-git e2e-static | collect
	remote volume e2e-image 100 | collect
	# HTTPS through Caddy with a real certificate. The names are under
	# sslip.io, which resolves to the server's own address; Let's Encrypt
	# limits certificates for sslip.io, so a failure here is a warning.
	local dash slug url code
	dash=$(host_ip | tr . -)
	for slug in image git static; do
		url="https://e2e-$slug.$dash.sslip.io/"
		code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 30 --retry 6 --retry-delay 10 --retry-all-errors "$url")
		if [[ $code =~ ^(200|304)$ ]]; then
			record PASS "https e2e-$slug" "$url -> $code"
		else
			record WARN "https e2e-$slug" "$url -> ${code:-no answer} (certificate or route; see the caddy journal)"
		fi
	done
}

ssh_timer() {
	on sudo keel ssh rollback >/dev/null 2>&1
	[[ $(remote ssh-state) == default ]] || record FAIL "ssh rollback" "still hardened after keel ssh rollback"
	on sudo keel ssh harden --minutes 2 >"$E2E_DIR/harden-2min.log" 2>&1 ||
		{
			record FAIL "ssh timer rollback" "harden --minutes 2 failed: $(tail -1 "$E2E_DIR/harden-2min.log")"
			return 0
		}
	[[ $(remote ssh-state) == hardened ]] || record FAIL "ssh timer rollback" "harden did not apply"
	echo "waiting 150 s for the rollback timer"
	sleep 150
	if [[ $(remote ssh-state) == default ]]; then
		record PASS "ssh timer rollback" "unconfirmed harden undone after 2 minutes"
	else
		record FAIL "ssh timer rollback" "still hardened after 150 s"
	fi
}

reboot_test() {
	on sudo keel ssh harden --minutes 30 >"$E2E_DIR/harden-reboot.log" 2>&1 ||
		record FAIL "boot guard" "harden --minutes 30 failed"
	on sudo systemctl reboot >/dev/null 2>&1 || true
	mux exit >/dev/null 2>&1 || true
	sleep 30
	wait_ssh "$USER_NAME" 40 || die "server did not come back after reboot"
	on true || die "SSH after reboot failed"
	# SSH comes up before the rest of the boot; services checked too early
	# show "activating". Wait for systemd to finish starting, up to 3 minutes.
	local state
	state=$(on "timeout 180 systemctl is-system-running --wait" 2>/dev/null)
	record INFO "boot finished" "systemctl is-system-running: ${state:-timeout after 180 s}"
	remote after-reboot | collect
	remote apps e2e-image e2e-git e2e-static | collect
	remote volume e2e-image 100 | collect
	# Leave SSH hardened and confirmed for the remaining checks.
	if ! { on sudo keel ssh harden >/dev/null 2>&1 && on_fresh sudo keel ssh confirm >/dev/null 2>&1; }; then
		record WARN "re-harden after reboot" "harden or confirm failed"
	fi
}

backup() {
	if [[ -z ${E2E_S3_ENDPOINT:-} || -z ${E2E_S3_BUCKET:-} || -z ${E2E_S3_ACCESS_KEY_ID:-} || -z ${E2E_S3_SECRET_ACCESS_KEY:-} ]]; then
		record SKIP "backup and restore" "no E2E_S3_* secrets"
		return 0
	fi
	[[ -s $E2E_DIR/backup-password ]] || {
		record FAIL "keel restore latest" "the panel step made no backup (no password saved)"
		return 0
	}
	# keel restore reads the same target from the environment.
	local prefix="keelhost-e2e/${GITHUB_RUN_ID:-local}-${E2E_OS:-os}"
	local envs
	envs=$(printf 'KEELHOST_BACKUP_ENDPOINT=%q KEELHOST_BACKUP_BUCKET=%q KEELHOST_BACKUP_PREFIX=%q KEELHOST_BACKUP_REGION=%q KEELHOST_BACKUP_ACCESS_KEY_ID=%q KEELHOST_BACKUP_SECRET_ACCESS_KEY=%q KEELHOST_BACKUP_PASSWORD=%q' \
		"$E2E_S3_ENDPOINT" "$E2E_S3_BUCKET" "$prefix" "${E2E_S3_REGION:-auto}" "$E2E_S3_ACCESS_KEY_ID" "$E2E_S3_SECRET_ACCESS_KEY" "$(cat "$E2E_DIR/backup-password")")
	if on "sudo env $envs keel restore latest" >"$E2E_DIR/restore.log" 2>&1; then
		record PASS "keel restore latest" "downloaded and checked"
	else
		record FAIL "keel restore latest" "$(tail -2 "$E2E_DIR/restore.log" | tr '\n' ' ')"
	fi
	if on "sudo systemctl stop keelhost && sudo env $envs keel restore latest --apply && sudo systemctl start keelhost" >>"$E2E_DIR/restore.log" 2>&1 &&
		on "sleep 5; systemctl is-active --quiet keelhost"; then
		record PASS "keel restore latest --apply" "panel running again on the restored state"
	else
		record FAIL "keel restore latest --apply" "$(tail -2 "$E2E_DIR/restore.log" | tr '\n' ' ')"
	fi
	sed -i 's/KEELHOST_BACKUP_[A-Z_]*=[^ ]*/<redacted>/g' "$E2E_DIR/restore.log"
}

logs() {
	on "sudo $REMOTE_DIR/tests/e2e/vultr/remote.sh logs /tmp/e2e-logs.tar.gz" >/dev/null 2>&1
	on "cat /tmp/e2e-logs.tar.gz" >"$E2E_DIR/server-logs.tar.gz" || record WARN "logs" "could not fetch the server logs"
}

rate_limit() {
	local host ok=0 dropped=0 i
	host=$(host_ip)
	# Let the per-minute budget refill first.
	sleep 65
	for i in $(seq 1 15); do
		if timeout 4 bash -c "exec 3<>/dev/tcp/$host/22" 2>/dev/null; then
			ok=$((ok + 1))
		else
			dropped=$((dropped + 1))
		fi
	done
	if ((dropped >= 3 && ok >= 5)); then
		record PASS "ssh rate limit (IPv4, from outside)" "15 quick connections: $ok accepted, $dropped dropped"
	else
		record FAIL "ssh rate limit (IPv4, from outside)" "15 quick connections: $ok accepted, $dropped dropped"
	fi
	record SKIP "ssh rate limit (IPv6, from outside)" "GitHub runners have no IPv6; only the ip6tables rule was checked"
}

uninstall() {
	remote uninstall "$REMOTE_DIR/packaging" | collect
}

summary() {
	local out=${GITHUB_STEP_SUMMARY:-/dev/stdout} fails
	{
		printf '### Keelhost on Vultr: %s (%s, %s)\n\n' "${E2E_OS:-?}" "${E2E_REGION:-?}" "${E2E_PLAN:-?}"
		printf '| Result | Check | Detail |\n| --- | --- | --- |\n'
		while IFS=$'\t' read -r st name detail; do
			detail=${detail//|/\\|}
			printf '| %s | %s | %s |\n' "$st" "$name" "${detail:0:300}"
		done <"$RESULTS"
	} >>"$out"
	fails=$(grep -c $'^FAIL\t' "$RESULTS" || true)
	echo "failed checks: $fails"
	((fails == 0))
}

STEP=${1:-}
shift || true
case $STEP in
keygen) keygen ;;
bootstrap) bootstrap "$@" ;;
upload) upload "$@" ;;
install) install ;;
server) server ;;
network) network ;;
firewall) firewall ;;
panel) panel ;;
ssh-timer) ssh_timer ;;
reboot) reboot_test ;;
backup) backup ;;
logs) logs ;;
rate-limit) rate_limit ;;
uninstall) uninstall ;;
summary) summary ;;
*)
	echo "usage: see the top of $0" >&2
	exit 2
	;;
esac
