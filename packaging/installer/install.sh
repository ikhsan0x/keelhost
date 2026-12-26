#!/usr/bin/env bash
# Keelhost installer for a fresh Ubuntu 24.04 or Debian 12 VPS.
#
#   sudo ./install.sh [--bundle DIR] [--harden-ssh] [--no-firewall] [--dry-run] [--yes]
#   sudo ./install.sh --uninstall [--purge] [--dry-run]
#
# DIR holds the release binaries (keelhost, keelhost-helper, keel, caddy)
# and the built web UI in DIR/web. In an unpacked release it is found by
# itself. The other files come from the packaging/ directory this script
# is in.
#
# --harden-ssh also runs `keel ssh harden` at the end (key-only logins,
# rolled back after 10 minutes unless confirmed from a new SSH login).
# --no-firewall leaves the host firewall off. Otherwise a first install turns
# it on when you are logged in over SSH and ufw is off: SSH, 80 and 443
# stay open, every other port closes. An update never changes it.
# --dry-run prints every change instead of making it. Read
# docs/runbooks/install.md before running it on a real server.
#
# --update is only for `keel update`, which first saves what it needs to
# go back to the old version.
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PKG=$(cd "$SCRIPT_DIR/.." && pwd)

LIB=/usr/lib/keelhost
WEB=/usr/share/keelhost/web
ETC=/etc/keelhost
STATE=/var/lib/keelhost
RELEASES=/var/lib/keelhost-releases
VOLUMES=/var/lib/keelhost-volumes
FIREWALL_DIR=/var/lib/keelhost-firewall
UNITS=/etc/systemd/system
MIN_RAM_MB=900
MIN_DISK_MB=5000

DRY_RUN=0
ASSUME_YES=0
BUNDLE=""
MODE=install
PURGE=0
HARDEN_SSH=0
RESTART_CADDY=1
RESTART_DOCKER=1
FIREWALL=1
# Set in preflight: nothing of Keelhost was on this server before.
FIRST_INSTALL=0

log() { printf '\033[1m==>\033[0m %s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
die() {
	printf 'error: %s\n' "$*" >&2
	exit 1
}

# Every change goes through run so --dry-run can show it instead.
run() {
	if ((DRY_RUN)); then
		printf '  [dry-run] %s\n' "$*"
	else
		"$@"
	fi
}

# write_file <mode> <path>: content from stdin.
write_file() {
	local mode=$1 path=$2
	if ((DRY_RUN)); then
		printf '  [dry-run] write %s (mode %s):\n' "$path" "$mode"
		sed 's/^/      /'
	else
		install -m "$mode" /dev/stdin "$path"
	fi
}

usage() {
	sed -n '2,21p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
	exit "${1:-0}"
}

parse_args() {
	while (($#)); do
		case $1 in
		--bundle)
			BUNDLE=${2:?--bundle needs a directory}
			shift
			;;
		--dry-run) DRY_RUN=1 ;;
		--yes | -y) ASSUME_YES=1 ;;
		--update) MODE=update ;;
		--uninstall) MODE=uninstall ;;
		--purge) PURGE=1 ;;
		--harden-ssh) HARDEN_SSH=1 ;;
		--no-firewall) FIREWALL=0 ;;
		-h | --help) usage 0 ;;
		*) usage 64 ;;
		esac
		shift
	done
}

confirm() {
	((ASSUME_YES || DRY_RUN)) && return 0
	local answer
	read -r -p "$1 [y/N] " answer
	[[ $answer == [yY]* ]]
}

preflight() {
	log "Checking the server"
	((EUID == 0)) || ((DRY_RUN)) || die "run as root (sudo)"
	# shellcheck source=/dev/null
	. /etc/os-release
	case "${ID:-}:${VERSION_ID:-}" in
	ubuntu:24.04 | debian:12) ;;
	*) die "supported systems are Ubuntu 24.04 and Debian 12 (found ${PRETTY_NAME:-unknown})" ;;
	esac
	local ram_mb disk_mb
	ram_mb=$(awk '/^MemTotal:/ {print int($2 / 1024)}' /proc/meminfo)
	((ram_mb >= MIN_RAM_MB)) || die "at least 1 GB RAM is needed (found ${ram_mb} MB)"
	disk_mb=$(df -Pm /var | awk 'NR == 2 {print $4}')
	((disk_mb >= MIN_DISK_MB)) || [[ $MODE == update ]] || die "at least 5 GB free on /var is needed (found ${disk_mb} MB)"
	command -v systemd-creds >/dev/null || die "systemd-creds is missing (systemd 250 or newer is needed)"
	if ! command -v ss >/dev/null; then
		warn "ss (iproute2) is missing; skipping the check that ports 80 and 443 are free"
	elif [[ -n $(ss -Hltn '( sport = :80 or sport = :443 )') ]]; then
		systemctl is-active --quiet caddy || die "ports 80/443 are in use by another program; stop it first"
	fi
	# An unpacked release has bundle/ next to packaging/.
	[[ -n $BUNDLE || ! -d $PKG/../bundle ]] || BUNDLE=$(cd "$PKG/../bundle" && pwd)
	[[ -n $BUNDLE ]] || die "--bundle DIR is required"
	local f
	for f in keelhost keelhost-helper keel caddy web/200.html; do
		[[ -e $BUNDLE/$f ]] || die "$BUNDLE/$f is missing"
	done
	if [[ $MODE == update ]]; then
		[[ -x $LIB/keel && -f $ETC/master-key.cred ]] || ((DRY_RUN)) || die "Keelhost is not installed here"
		# Apps stay up during an update: Docker and Caddy restart only when
		# what they run with changes.
		cmp -s "$PKG/docker/daemon.json" /etc/docker/daemon.json && RESTART_DOCKER=0
		cmp -s "$BUNDLE/caddy" /usr/bin/caddy &&
			cmp -s "$PKG/caddy/caddy-keelhost.conf" "$UNITS/caddy.service.d/keelhost.conf" && RESTART_CADDY=0
		return 0
	fi
	[[ -e $STATE/state.db || -e $FIREWALL_DIR/rules.json ]] || FIRST_INSTALL=1
	if command -v docker >/dev/null && [[ -n $(docker ps -aq 2>/dev/null) ]]; then
		warn "Docker already has containers. Turning on userns-remap hides them from Docker until it is turned off again."
		confirm "Continue anyway?" || die "stopped; nothing was changed"
	fi
}

install_packages() {
	local packages=(docker.io iptables nftables ca-certificates git restic unattended-upgrades)
	# Wait for another apt (often unattended-upgrades) instead of failing.
	local apt=(env DEBIAN_FRONTEND=noninteractive apt-get -q -o DPkg::Lock::Timeout=300)
	local upgrade=()
	if [[ $MODE == update ]]; then
		# An update adds what the new version needs and leaves the versions
		# that are here alone, so it never restarts Docker through apt.
		upgrade=(--no-upgrade)
		local states
		states=$(dpkg-query -W -f '${db:Status-Status}\n' "${packages[@]}" 2>/dev/null) &&
			! grep -qvx installed <<<"$states" && return 0
	fi
	log "Installing Docker, firewall tools, Git and restic from the distribution"
	run "${apt[@]}" update
	run "${apt[@]}" install -y "${upgrade[@]}" "${packages[@]}"
}

create_users() {
	log "Creating the keelhost and caddy system users"
	if ! id keelhost >/dev/null 2>&1; then
		run useradd --system --home-dir "$STATE" --no-create-home --shell /usr/sbin/nologin keelhost
	fi
	if ! id caddy >/dev/null 2>&1; then
		run useradd --system --home-dir /var/lib/caddy --create-home --shell /usr/sbin/nologin caddy
	fi
}

install_files() {
	log "Installing binaries and the web UI"
	run install -d -m 0755 "$LIB" "$(dirname "$WEB")"
	run install -d -m 0750 -o root -g keelhost "$ETC"
	# The helper unit lists this in ReadWritePaths, so it must exist before
	# either service starts.
	run install -d -m 0700 -o keelhost -g keelhost "$STATE"
	# Git builds: the panel clones into checkouts/ and writes build
	# contexts to builds/, which the helper reads (--build-dir).
	run install -d -m 0700 -o keelhost -g keelhost "$STATE/checkouts" "$STATE/builds"
	# Backups: restic's cache and the per-run staging copy (see backups.md).
	run install -d -m 0700 -o keelhost -g keelhost "$STATE/restic-cache" "$STATE/backup-staging"
	# App volumes (ADR-0012): root-owned and outside the panel's state, so
	# the panel user can neither read the images nor reach the mounts.
	run install -d -m 0711 -o root -g root "$VOLUMES"
	# Host firewall rules (ADR-0022): root only.
	run install -d -m 0700 -o root -g root "$FIREWALL_DIR"
	run install -m 0755 "$BUNDLE/keelhost" "$BUNDLE/keelhost-helper" "$BUNDLE/keel" "$LIB/"
	run install -m 0755 "$PKG/firewall/keelhost-firewall.sh" "$LIB/"
	run ln -sf "$LIB/keel" /usr/bin/keel
	run rm -rf "$WEB"
	run cp -R "$BUNDLE/web" "$WEB"
	run install -m 0755 "$BUNDLE/caddy" /usr/bin/caddy

	local uid gid
	uid=$(id -u keelhost 2>/dev/null || echo 999)
	gid=$(id -g keelhost 2>/dev/null || echo 999)
	write_file 0644 "$ETC/helper.env" <<-ENV
		KEELHOST_UID=$uid
		KEELHOST_GID=$gid
	ENV
}

configure_docker() {
	log "Configuring Docker (userns-remap, no inter-container traffic, loopback ports, capped logs)"
	run install -d -m 0755 /etc/docker
	if [[ -f /etc/docker/daemon.json ]] && ! cmp -s /etc/docker/daemon.json "$PKG/docker/daemon.json"; then
		run cp /etc/docker/daemon.json "/etc/docker/daemon.json.before-keelhost"
		warn "saved the old Docker config as /etc/docker/daemon.json.before-keelhost"
	fi
	run install -m 0644 "$PKG/docker/daemon.json" /etc/docker/daemon.json
	run install -m 0644 "$PKG/firewall/keelhost-firewall.service" "$UNITS/"
}

configure_host() {
	log "Applying kernel hardening (sysctl)"
	run install -m 0644 "$PKG/sysctl/90-keelhost.conf" /etc/sysctl.d/
	run sysctl --quiet --system
	# App volumes are loop-mounted ext4 images.
	write_file 0644 /etc/modules-load.d/keelhost.conf <<-MODULES
		loop
	MODULES
	run modprobe loop

	log "Turning on automatic security updates (unattended-upgrades, no automatic reboot)"
	write_file 0644 /etc/apt/apt.conf.d/20auto-upgrades <<-'APT'
		APT::Periodic::Update-Package-Lists "1";
		APT::Periodic::Unattended-Upgrade "1";
	APT
	# Security pockets only: Debian's default list also takes point-release
	# updates. Read after 50unattended-upgrades, so #clear drops its lists.
	write_file 0644 /etc/apt/apt.conf.d/52keelhost-unattended-upgrades <<-'APT'
		// Written by the Keelhost installer: security updates only.
		#clear Unattended-Upgrade::Allowed-Origins;
		#clear Unattended-Upgrade::Origins-Pattern;
		Unattended-Upgrade::Origins-Pattern {
		        "origin=Debian,codename=${distro_codename}-security,label=Debian-Security";
		        "origin=Ubuntu,archive=${distro_codename}-security";
		        "origin=UbuntuESMApps,archive=${distro_codename}-apps-security";
		        "origin=UbuntuESM,archive=${distro_codename}-infra-security";
		};
		Unattended-Upgrade::Automatic-Reboot "false";
	APT
}

configure_caddy() {
	log "Configuring Caddy (admin API on a root-only socket)"
	if [[ ! -f /lib/systemd/system/caddy.service && ! -f $UNITS/caddy.service ]]; then
		run install -m 0644 "$PKG/caddy/caddy.service" "$UNITS/"
	fi
	run install -d -m 0755 "$UNITS/caddy.service.d"
	run install -m 0644 "$PKG/caddy/caddy-keelhost.conf" "$UNITS/caddy.service.d/keelhost.conf"
	# Not in $ETC: that directory is closed to the caddy user (0750
	# root:keelhost), and Caddy reads this file as itself.
	run install -d -m 0755 /etc/caddy
	run install -m 0644 "$PKG/caddy/bootstrap.json" /etc/caddy/keelhost-bootstrap.json
}

ufw_active() {
	command -v ufw >/dev/null && grep -q '^Status: active' <<<"$(ufw status 2>/dev/null)"
}

# Some images ship with ufw on and only SSH allowed (Vultr's Ubuntu 24.04
# does). Caddy needs 80 for HTTP-01 and 443 for the apps.
open_ufw() {
	ufw_active || return 0
	log "ufw is on: allowing HTTP and HTTPS (80/tcp, 443/tcp) for Caddy"
	run ufw allow 80/tcp comment 'Keelhost (Caddy)'
	run ufw allow 443/tcp comment 'Keelhost (Caddy)'
}

create_master_key() {
	if [[ -f $ETC/master-key.cred ]]; then
		log "Keeping the existing master key"
		return
	fi
	log "Creating the master key (systemd-creds; bound to the TPM when there is one)"
	if ((DRY_RUN)); then
		printf '  [dry-run] keel gen-master-key | systemd-creds encrypt --name=keelhost-master-key - %s\n' "$ETC/master-key.cred"
		return
	fi
	"$LIB/keel" gen-master-key |
		systemd-creds encrypt --name=keelhost-master-key - "$ETC/master-key.cred"
	chmod 0600 "$ETC/master-key.cred"
}

start_services() {
	log "Starting services"
	run install -m 0644 "$PKG/systemd/keelhost-helper.service" "$PKG/systemd/keelhost.service" \
		"$PKG/systemd/keelhost-volumes.service" "$PKG/systemd/keelhost-volumes.path" \
		"$PKG/systemd/keelhost-ssh-guard.service" "$PKG/systemd/keelhost-hostfw.service" "$UNITS/"
	run systemctl daemon-reload
	run systemctl enable docker keelhost-firewall caddy keelhost-volumes.service keelhost-volumes.path \
		keelhost-ssh-guard keelhost-hostfw keelhost-helper keelhost
	run systemctl start keelhost-volumes.path
	run systemctl start keelhost-volumes.service
	((!RESTART_DOCKER)) || run systemctl restart docker
	((!RESTART_CADDY)) || run systemctl restart caddy
	run systemctl restart keelhost-firewall keelhost-helper keelhost
}

# Closes every port but SSH, 80 and 443 on a new server. keel refuses unless
# someone is logged in over SSH through a port that stays open, so this
# cannot lock out the person running it. Never fatal.
start_firewall() {
	((FIRST_INSTALL)) || return 0
	if ((!FIREWALL)); then
		log "Leaving the host firewall off (--no-firewall)"
		return 0
	fi
	if ufw_active; then
		log "Leaving the host firewall off: ufw already closes the other ports"
		return 0
	fi
	log "Turning on the host firewall (SSH, 80 and 443 stay open)"
	if ((DRY_RUN)); then
		printf '  [dry-run] keel firewall on\n'
	elif ! "$LIB/keel" firewall on; then
		warn "the host firewall is off. Turn it on in the panel under Firewall, or run: sudo keel firewall on"
	fi
}

print_next_steps() {
	local token="<token>"
	if ((!DRY_RUN)); then
		local _
		for _ in $(seq 1 20); do
			[[ -f $STATE/state.db ]] && break
			sleep 1
		done
		token=$(runuser -u keelhost -- "$LIB/keel" bootstrap-token 2>/dev/null) || token="(run: sudo -u keelhost keel bootstrap-token)"
	fi
	cat <<-DONE

		Keelhost is installed. The panel listens on 127.0.0.1:8470 only.

		1. From your computer, open a tunnel:
		     ssh -L 8470:127.0.0.1:8470 <you>@<this server>
		2. Open http://localhost:8470 and use this setup token (valid 30 minutes):
		     $token
		3. Set up your authenticator app and save the recovery codes.

	DONE
	if ((!HARDEN_SSH)); then
		cat <<-'DONE'
			SSH still accepts passwords. Once you log in with a key, run
			  sudo keel ssh harden
			to allow keys only (see docs/runbooks/ssh.md).

		DONE
	fi
}

# Last, so a refusal never leaves the panel half installed. A failure here
# is a warning: the install itself is done and SSH is left as it was.
harden_ssh() {
	((HARDEN_SSH)) || return 0
	log "Hardening SSH (key-only logins)"
	# A dry run installed nothing, so it asks the bundle's keel.
	local keel=$LIB/keel dry=()
	((DRY_RUN)) && keel=$BUNDLE/keel dry=(--dry-run)
	if ! "$keel" ssh harden "${dry[@]}"; then
		warn "SSH was left unchanged. Fix the problem above, then run: sudo keel ssh harden"
		return 0
	fi
	((DRY_RUN)) && return 0
	cat <<-'DONE'

		SSH now allows keys only, for the next 10 minutes. Keep this session
		open, log in again from a NEW terminal with your key, and run there:
		  sudo keel ssh confirm
		If you do not, the old settings come back by themselves.

	DONE
}

uninstall() {
	log "Removing Keelhost services and files"
	# An unconfirmed `keel ssh harden` is undone now: its timer would run a
	# keel that is about to be removed.
	if [[ -f $ETC/ssh-harden.pending && -x $LIB/keel ]]; then
		run "$LIB/keel" ssh rollback || warn "could not undo the unconfirmed SSH change; see docs/runbooks/ssh.md"
	fi
	# The host firewall goes too: nobody could change its rules anymore.
	if [[ -f $FIREWALL_DIR/rules.json && -x $LIB/keel ]]; then
		run "$LIB/keel" firewall off || warn "could not turn the host firewall off; run: nft delete table inet keelhost"
	fi
	run systemctl disable --now keelhost keelhost-helper keelhost-firewall keelhost-volumes.path keelhost-volumes.service \
		keelhost-ssh-guard keelhost-hostfw || true
	# Addresses blocked after failed SSH logins (ADR-0028); the helper that
	# would lift them is gone.
	if command -v nft >/dev/null && nft list table inet keelhost_ssh >/dev/null 2>&1; then
		run nft delete table inet keelhost_ssh
	fi
	run rm -f "$UNITS/keelhost.service" "$UNITS/keelhost-helper.service" "$UNITS/keelhost-firewall.service" \
		"$UNITS/keelhost-volumes.service" "$UNITS/keelhost-volumes.path" "$UNITS/keelhost-ssh-guard.service" \
		"$UNITS/keelhost-hostfw.service" /etc/modules-load.d/keelhost.conf
	run rm -f "$UNITS/caddy.service.d/keelhost.conf" /etc/caddy/keelhost-bootstrap.json /etc/sysctl.d/90-keelhost.conf /usr/bin/keel \
		/etc/apt/apt.conf.d/52keelhost-unattended-upgrades
	# The SSH settings stay: removing them would turn password logins back
	# on without the owner asking. (keel, and so `keel ssh rollback`, is gone.)
	if command -v ufw >/dev/null && grep -q "Keelhost (Caddy)" <<<"$(ufw status 2>/dev/null)"; then
		log "Kept the ufw rules for 80/tcp and 443/tcp. Remove them with: ufw delete allow 80/tcp; ufw delete allow 443/tcp"
	fi
	if [[ -f /etc/ssh/sshd_config.d/10-keelhost.conf ]]; then
		log "Kept /etc/ssh/sshd_config.d/10-keelhost.conf (key-only SSH). Delete it and reload ssh to undo."
	fi
	run rm -rf "$LIB" "$(dirname "$WEB")"
	run systemctl daemon-reload
	if ((PURGE)); then
		confirm "Delete $STATE and $ETC, including the master key and every app's settings?" || return 0
		run rm -rf "$STATE" "$ETC" "$RELEASES" "$FIREWALL_DIR"
		run userdel keelhost || true
		# App data is never deleted by --yes alone: it needs an answer typed here.
		if [[ -d $VOLUMES ]] && { ((!ASSUME_YES)) || ((DRY_RUN)); } &&
			confirm "Also delete every app volume in $VOLUMES, with the apps' data?"; then
			local m
			for m in "$VOLUMES"/mnt/*; do
				[[ -d $m ]] && mountpoint -q "$m" && run umount "$m"
			done
			run rm -rf "$VOLUMES"
		elif [[ -d $VOLUMES ]]; then
			log "Kept the app volumes in $VOLUMES. See docs/runbooks/volumes.md to remove them."
		fi
	else
		log "Kept $STATE, $ETC and $VOLUMES (use --purge to delete them). App containers were left running."
	fi
}

main() {
	parse_args "$@"
	if [[ $MODE == uninstall ]]; then
		uninstall
		return
	fi
	preflight
	install_packages
	create_users
	install_files
	configure_docker
	configure_host
	configure_caddy
	open_ufw
	create_master_key
	start_services
	[[ $MODE == install ]] || return 0
	start_firewall
	print_next_steps
	harden_ssh
}

main "$@"
