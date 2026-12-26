#!/usr/bin/env bash
# Checks that run ON the test server, as root (docs/runbooks/e2e-vultr.md).
#
#   remote.sh facts            what the fresh image ships with (INFO lines)
#   remote.sh server           checks after the install
#   remote.sh ssh-state        prints "hardened" or "default"
#   remote.sh apps SLUG...     each app's container runs and its volume is mounted
#   remote.sh firewall-prepare PORT  ufw off, and a listener on PORT
#   remote.sh after-reboot     services and apps came back after a restart
#   remote.sh uninstall DIR    runs the uninstaller and checks what it leaves
#   remote.sh logs OUT.tar.gz  collects journals and configs
#
# Results are lines "RESULT<TAB>PASS|FAIL|WARN|INFO<TAB>name<TAB>detail";
# the runner collects them. Everything else is log output.
set -uo pipefail

result() { printf 'RESULT\t%s\t%s\t%s\n' "$1" "$2" "${3:-}"; }
check() { # check NAME DETAIL CMD...: PASS if CMD succeeds
	local name=$1 detail=$2
	shift 2
	if "$@" >/dev/null 2>&1; then result PASS "$name" "$detail"; else result FAIL "$name" "$detail"; fi
}

SERVICES=(docker keelhost-firewall caddy keelhost-helper keelhost keelhost-volumes.path)

facts() {
	# shellcheck source=/dev/null
	. /etc/os-release
	result INFO os "$PRETTY_NAME, kernel $(uname -r), $(awk '/^MemTotal:/ {print int($2/1024)}' /proc/meminfo) MB RAM"
	result INFO sshd "$(sshd -V 2>&1 | head -1)"
	local unit=ssh.service
	systemctl list-unit-files ssh.service >/dev/null 2>&1 || unit=sshd.service
	result INFO ssh-unit "ssh.socket $(systemctl is-active ssh.socket 2>/dev/null || true), $unit $(systemctl is-active "$unit" 2>/dev/null || true)"
	result INFO sshd-defaults "$(sshd -T 2>/dev/null | grep -E '^(passwordauthentication|permitrootlogin|kbdinteractiveauthentication) ' | tr '\n' ' ')"
	if command -v ufw >/dev/null && grep -q 'Status: active' <<<"$(ufw status 2>/dev/null)"; then
		result INFO ufw-on-image "ufw is active on the fresh image: $(ufw status | grep -E 'ALLOW' | tr -s ' ' | tr '\n' ';')"
	else
		result INFO ufw-on-image "ufw not active"
	fi
}

server() {
	local s
	for s in "${SERVICES[@]}"; do
		check "service $s" "systemctl is-active $s" systemctl is-active --quiet "$s"
	done
	result INFO versions "$(docker version --format 'docker {{.Server.Version}}' 2>/dev/null), $(caddy version 2>/dev/null | cut -d' ' -f1), $(restic version 2>/dev/null | cut -d' ' -f1-2), $(git --version)"

	# The panel and the helper must not listen on public addresses.
	local listeners
	listeners=$(ss -Hltn | awk '{print $4}')
	if grep -qE '^(127\.0\.0\.1|\[::1\]):8470$' <<<"$listeners" && ! grep -qE '^(0\.0\.0\.0|\*|\[::\]):8470$' <<<"$listeners"; then
		result PASS "panel on loopback only" "$(grep 8470 <<<"$listeners" | tr '\n' ' ')"
	else
		result FAIL "panel on loopback only" "$(tr '\n' ' ' <<<"$listeners")"
	fi
	local public
	public=$(grep -vE '^(127\.|\[::1\]|\[::ffff:127\.)' <<<"$listeners" | grep -vE ':(22|80|443)$' | tr '\n' ' ')
	if [[ -z $public ]]; then
		result PASS "no other public listeners" "only 22, 80, 443 outside loopback"
	else
		result FAIL "no other public listeners" "$public"
	fi

	# SSH rate limit rules (IPv4 and IPv6).
	if grep -q hashlimit <<<"$(iptables -S KEELHOST-IN 2>/dev/null)"; then
		result PASS "ssh rate limit rule (IPv4)" "$(iptables -S KEELHOST-IN | grep -c hashlimit) hashlimit rule(s)"
	else
		result FAIL "ssh rate limit rule (IPv4)" "no hashlimit rule in KEELHOST-IN"
	fi
	if grep -q hashlimit <<<"$(ip6tables -S KEELHOST-IN 2>/dev/null)"; then
		result PASS "ssh rate limit rule (IPv6)" "$(ip6tables -S KEELHOST-IN | grep hashlimit | grep -o 'hashlimit-srcmask [0-9]*' | head -1)"
	else
		result FAIL "ssh rate limit rule (IPv6)" "no hashlimit rule in ip6tables KEELHOST-IN"
	fi

	# Security updates only.
	local origins
	origins=$(grep -m1 'Allowed origins are' <<<"$(unattended-upgrade --dry-run --debug 2>&1)" || true)
	if [[ -n $origins ]] && ! grep -qiE "updates|backports|proposed" <<<"${origins//security/}"; then
		result PASS "unattended-upgrades security only" "${origins#*are: }"
	else
		result FAIL "unattended-upgrades security only" "${origins:-no 'Allowed origins' line}"
	fi

	# The installer opens 80 and 443 when ufw is on.
	if command -v ufw >/dev/null && grep -q 'Status: active' <<<"$(ufw status 2>/dev/null)"; then
		local rules
		rules=$(ufw status)
		if grep -qE '^80/tcp +ALLOW' <<<"$rules" && grep -qE '^443/tcp +ALLOW' <<<"$rules"; then
			result PASS "ufw allows 80 and 443" "installer added the rules"
		else
			result FAIL "ufw allows 80 and 443" "$(grep ALLOW <<<"$rules" | tr -s ' ' | tr '\n' ';')"
		fi
	fi
	result INFO "keel ssh status" "$(keel ssh status 2>&1 | tr '\n' ' ' | head -c 400)"
	result INFO memory "idle: $(free -m | awk '/^Mem:/ {print $3 " MB used of " $2 " MB"}')"
	containers
}

containers() {
	# Containers: no cloud metadata, no host services. A container that
	# cannot start at all would look like a pass, so that is checked first.
	local gw
	gw=$(docker network inspect bridge --format '{{(index .IPAM.Config 0).Gateway}}' 2>/dev/null)
	docker pull -q alpine:3 >/dev/null 2>&1 ||
		{ docker pull -q mirror.gcr.io/library/alpine:3 >/dev/null 2>&1 && docker tag mirror.gcr.io/library/alpine:3 alpine:3; }
	if ! docker run --rm alpine:3 true >/dev/null 2>&1; then
		result FAIL "test container starts" "docker run alpine:3 failed: $(docker run --rm alpine:3 true 2>&1 | tail -1)"
		return 0
	fi
	if docker run --rm alpine:3 wget -T 4 -qO- http://1.1.1.1/ >/dev/null 2>&1; then
		result INFO "container reaches the internet" "http://1.1.1.1/ answered"
	else
		result WARN "container reaches the internet" "http://1.1.1.1/ did not answer; the checks below may pass for the wrong reason"
	fi
	if docker run --rm alpine:3 wget -T 4 -qO- http://169.254.169.254/ >/dev/null 2>&1; then
		result FAIL "container cannot reach metadata" "169.254.169.254 answered"
	else
		result PASS "container cannot reach metadata" "169.254.169.254 blocked"
	fi
	if [[ -n $gw ]] && docker run --rm alpine:3 sh -c "nc -z -w 3 $gw 8470 || nc -z -w 3 $gw 22" >/dev/null 2>&1; then
		result FAIL "container cannot reach host services" "$gw:8470 or :22 answered"
	else
		result PASS "container cannot reach host services" "${gw:-gateway}:8470 and :22 blocked"
	fi
	result INFO "helper socket" "$(stat -c '%a %U:%G' /run/keelhost/helper.sock 2>&1)"
}

ssh_state() {
	if [[ -f /etc/ssh/sshd_config.d/10-keelhost.conf ]] && grep -qx 'passwordauthentication no' <<<"$(sshd -T 2>/dev/null)"; then
		echo hardened
	else
		echo default
	fi
}

apps() {
	local slug id
	for slug in "$@"; do
		id=$(docker ps -q --filter "label=keelhost.app=$slug" --filter status=running | head -1)
		if [[ -n $id ]]; then
			result PASS "app $slug container running" "$(docker inspect -f '{{.Config.Image}} {{.State.Status}} restarts={{.RestartCount}}' "$id")"
		else
			result FAIL "app $slug container running" "$(docker ps -a --format '{{.Names}} {{.Status}}' | tr '\n' ';')"
		fi
	done
}

volume() { # volume SLUG MIB: mounted, with a filesystem of more than MIB
	local slug=$1 want=$2 have
	have=$(df -m --output=size "/var/lib/keelhost-volumes/mnt/$slug" 2>/dev/null | tail -1 | tr -d ' ')
	check "volume $slug has its new size" "${have:-0} MiB" test "${have:-0}" -gt "$want"
	if findmnt -n "/var/lib/keelhost-volumes/mnt/$slug" >/dev/null 2>&1; then
		result PASS "volume $slug mounted" "$(findmnt -n -o SOURCE,FSTYPE,OPTIONS "/var/lib/keelhost-volumes/mnt/$slug" | tr -s ' ')"
	else
		result FAIL "volume $slug mounted" "$(findmnt -t ext4 -n | grep keelhost || echo 'no keelhost mounts')"
	fi
}

firewall_prepare() {
	if command -v ufw >/dev/null; then ufw --force disable >/dev/null 2>&1; fi
	systemd-run --quiet --collect --unit=keelhost-e2e-listener python3 -m http.server "$1" >/dev/null 2>&1 ||
		result WARN "test listener" "could not start on port $1"
	sleep 2
}

after_reboot() {
	local s
	# Loaded by keelhost-hostfw at boot, before the network was up.
	if systemctl is-active --quiet keelhost-hostfw && grep -q '^Firewall: on$' <<<"$(keel firewall status 2>&1)"; then
		result PASS "after reboot: host firewall" "$(journalctl -b -u keelhost-hostfw --no-pager -o cat 2>/dev/null | head -1)"
	else
		result FAIL "after reboot: host firewall" "$(systemctl is-active keelhost-hostfw); $(keel firewall status 2>&1 | head -1)"
	fi
	for s in "${SERVICES[@]}"; do
		if systemctl is-active --quiet "$s"; then
			result PASS "after reboot: $s" "active"
		else
			result FAIL "after reboot: $s" "$(systemctl is-active "$s"); $(journalctl -b -u "$s" --no-pager -o cat 2>/dev/null | tail -2 | tr '\n' ' ')"
		fi
	done
	if [[ $(ssh_state) == default && ! -f /etc/keelhost/ssh-harden.pending ]]; then
		result PASS "boot guard undid unconfirmed SSH change" "10-keelhost.conf removed at boot"
	else
		result FAIL "boot guard undid unconfirmed SSH change" "state $(ssh_state), pending file $(test -f /etc/keelhost/ssh-harden.pending && echo present || echo absent)"
	fi
	result INFO "boot guard journal" "$(journalctl -b -u keelhost-ssh-guard --no-pager -o cat 2>/dev/null | tail -3 | tr '\n' ' ')"
}

uninstall() {
	local pkg=$1
	if "$pkg/installer/install.sh" --uninstall --yes >/tmp/e2e-uninstall.log 2>&1; then
		result PASS "uninstall exit 0" "install.sh --uninstall --yes"
	else
		result FAIL "uninstall exit 0" "$(tail -3 /tmp/e2e-uninstall.log | tr '\n' ' ')"
	fi
	local left=""
	local s
	for s in keelhost keelhost-helper keelhost-firewall; do
		systemctl is-active --quiet "$s" && left+="$s "
	done
	if [[ -z $left && ! -e /usr/lib/keelhost && -d /var/lib/keelhost ]]; then
		result PASS "uninstall keeps data, removes services" "/var/lib/keelhost kept"
	else
		result FAIL "uninstall keeps data, removes services" "still active: ${left:-none}; /usr/lib/keelhost $(test -e /usr/lib/keelhost && echo present || echo gone)"
	fi
}

logs() {
	local out=$1 dir
	dir=$(mktemp -d)
	local u
	for u in keelhost keelhost-helper caddy docker keelhost-firewall keelhost-hostfw keelhost-volumes keelhost-ssh-guard ssh sshd cloud-final; do
		journalctl -u "$u" --no-pager -o short-iso >"$dir/journal-$u.log" 2>&1 || true
	done
	journalctl -b -1 --no-pager -o short-iso >"$dir/journal-previous-boot.log" 2>&1 || true
	cp /tmp/e2e-*.log "$dir/" 2>/dev/null || true
	sshd -T >"$dir/sshd-T.txt" 2>&1 || true
	iptables -S >"$dir/iptables.txt" 2>&1 || true
	ip6tables -S >"$dir/ip6tables.txt" 2>&1 || true
	nft list ruleset >"$dir/nft.txt" 2>&1 || true
	ss -ltnup >"$dir/ss.txt" 2>&1 || true
	docker ps -a >"$dir/docker-ps.txt" 2>&1 || true
	free -m >"$dir/free.txt" 2>&1 || true
	df -h >"$dir/df.txt" 2>&1 || true
	tar -czf "$out" -C "$dir" .
	chmod 644 "$out"
}

cmd=${1:-}
shift || true
case $cmd in
facts) facts ;;
server) server ;;
ssh-state) ssh_state ;;
apps) apps "$@" ;;
volume) volume "$@" ;;
firewall-prepare) firewall_prepare "$@" ;;
after-reboot) after_reboot ;;
uninstall) uninstall "$@" ;;
logs) logs "$@" ;;
*)
	echo "usage: see the top of $0" >&2
	exit 2
	;;
esac
