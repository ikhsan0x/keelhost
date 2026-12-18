#!/usr/bin/env bash
# Network rules for app containers, applied after Docker starts.
#
#   * Containers cannot reach cloud metadata endpoints (credential theft).
#   * Nothing from the public interfaces can open a connection to a
#     container directly; public traffic reaches apps only through Caddy on
#     the host. (Docker publishes ports past UFW otherwise; see ADR-0006.)
#   * Containers cannot open connections to services on the host itself
#     (SSH, the panel, the Caddy admin socket's HTTP siblings, databases).
#   * Each source address may open at most SSH_RATE new SSH connections
#     (burst SSH_BURST) before further ones are dropped, which slows
#     password and key guessing. IPv6 sources are grouped by /64, since one
#     host usually owns a whole /64. Ports come from `sshd -T`.
#
# Rules live in our own chains so re-running the script replaces them
# instead of stacking duplicates. `stop` removes them.
set -euo pipefail

CHAIN_FWD=KEELHOST-FWD
CHAIN_IN=KEELHOST-IN
METADATA_V4=(169.254.169.254/32 100.100.100.200/32)
METADATA_V6=(fd00:ec2::254/128)
SSH_RATE=${KEELHOST_SSH_RATE:-10/minute}
SSH_BURST=${KEELHOST_SSH_BURST:-10}

have_ip6() { command -v ip6tables >/dev/null && ip6tables -L DOCKER-USER -n >/dev/null 2>&1; }

# Interfaces that carry the default route: the "public" side.
public_ifaces() {
	{
		ip -4 route show default 2>/dev/null
		ip -6 route show default 2>/dev/null
	} | awk '{for (i = 1; i < NF; i++) if ($i == "dev") print $(i + 1)}' | sort -u
}

# The ports sshd listens on, comma separated (22 when sshd cannot say).
ssh_ports() {
	local ports
	ports=$(sshd -T 2>/dev/null | awk '$1 == "port" {print $2}' | sort -un | paste -sd, -) || true
	[[ $ports =~ ^[0-9]+(,[0-9]+)*$ ]] || ports=22
	printf '%s\n' "$ports"
}

# reset <iptables|ip6tables> <chain> <parent> <jump-match...>
reset_chain() {
	local tool=$1 chain=$2 parent=$3
	shift 3
	"$tool" -N "$chain" 2>/dev/null || "$tool" -F "$chain"
	while "$tool" -D "$parent" "$@" -j "$chain" 2>/dev/null; do :; done
	"$tool" -I "$parent" 1 "$@" -j "$chain"
}

remove_chain() {
	local tool=$1 chain=$2 parent=$3
	shift 3
	while "$tool" -D "$parent" "$@" -j "$chain" 2>/dev/null; do :; done
	"$tool" -F "$chain" 2>/dev/null || true
	"$tool" -X "$chain" 2>/dev/null || true
}

apply_family() {
	local tool=$1 srcmask=$2 ports=$3
	shift 3
	local metadata=("$@")
	reset_chain "$tool" "$CHAIN_FWD" DOCKER-USER
	"$tool" -A "$CHAIN_FWD" -m conntrack --ctstate RELATED,ESTABLISHED -j RETURN
	for dst in "${metadata[@]}"; do
		"$tool" -A "$CHAIN_FWD" -d "$dst" -j DROP
	done
	local iface
	while read -r iface; do
		[[ -n $iface ]] && "$tool" -A "$CHAIN_FWD" -i "$iface" -m conntrack --ctstate NEW -j DROP
	done < <(public_ifaces)
	"$tool" -A "$CHAIN_FWD" -j RETURN

	# Containers live behind docker0 and the per-app br-* bridges.
	reset_chain "$tool" "$CHAIN_IN" INPUT
	"$tool" -A "$CHAIN_IN" -m conntrack --ctstate RELATED,ESTABLISHED -j RETURN
	"$tool" -A "$CHAIN_IN" -i docker0 -j DROP
	"$tool" -A "$CHAIN_IN" -i br-+ -j DROP
	"$tool" -A "$CHAIN_IN" ! -i lo -p tcp -m multiport --dports "$ports" \
		-m conntrack --ctstate NEW \
		-m hashlimit --hashlimit-name keelhost-ssh --hashlimit-mode srcip \
		--hashlimit-srcmask "$srcmask" --hashlimit-above "$SSH_RATE" \
		--hashlimit-burst "$SSH_BURST" --hashlimit-htable-expire 120000 -j DROP
	"$tool" -A "$CHAIN_IN" -j RETURN
}

start() {
	iptables -L DOCKER-USER -n >/dev/null 2>&1 || {
		echo "keelhost-firewall: DOCKER-USER chain missing; is Docker running?" >&2
		exit 1
	}
	local ports
	ports=$(ssh_ports)
	apply_family iptables 32 "$ports" "${METADATA_V4[@]}"
	if have_ip6; then
		apply_family ip6tables 64 "$ports" "${METADATA_V6[@]}"
	fi
}

stop() {
	for tool in iptables ip6tables; do
		command -v "$tool" >/dev/null || continue
		remove_chain "$tool" "$CHAIN_FWD" DOCKER-USER
		remove_chain "$tool" "$CHAIN_IN" INPUT
	done
}

case "${1:-start}" in
start) start ;;
stop) stop ;;
*)
	echo "usage: $0 [start|stop]" >&2
	exit 64
	;;
esac
