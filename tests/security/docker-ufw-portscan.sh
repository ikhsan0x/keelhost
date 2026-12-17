#!/usr/bin/env bash
# Spike: does a port published by Docker bypass UFW, and does the Keelhost
# fix (publish on 127.0.0.1 + DOCKER-USER drop) close it?
#
# Run ONLY on a fresh, disposable VPS (Ubuntu 24.04, 1 GB). It changes UFW
# and iptables rules. See docs/runbooks/docker-vs-ufw-port-scan.md.
#
#   On the VPS (as root):      ./docker-ufw-portscan.sh server
#   From another machine:      ./docker-ufw-portscan.sh scan <vps-ip>
#   On the VPS (as root):      ./docker-ufw-portscan.sh fix
#   From another machine:      ./docker-ufw-portscan.sh scan <vps-ip>
#   On the VPS (as root):      ./docker-ufw-portscan.sh cleanup
set -euo pipefail

PUBLIC_PORT=18080     # published on 0.0.0.0 (the risky default)
LOOPBACK_PORT=18081   # published on 127.0.0.1 (the Keelhost default)
IMAGE="nginx:alpine"

need_root() { [[ $EUID -eq 0 ]] || { echo "run as root on the VPS" >&2; exit 1; }; }

ext_if() { ip route show default | awk '{print $5; exit}'; }

server() {
  need_root
  command -v docker >/dev/null || { echo "install Docker first (get.docker.com)" >&2; exit 1; }
  apt-get install -y ufw >/dev/null
  ufw --force reset >/dev/null
  ufw default deny incoming
  ufw default allow outgoing
  ufw allow 22/tcp
  ufw --force enable
  docker rm -f kh-scan-public kh-scan-loopback >/dev/null 2>&1 || true
  docker run -d --name kh-scan-public -p "0.0.0.0:${PUBLIC_PORT}:80" "$IMAGE" >/dev/null
  docker run -d --name kh-scan-loopback -p "127.0.0.1:${LOOPBACK_PORT}:80" "$IMAGE" >/dev/null
  echo "== versions"; docker version --format 'docker {{.Server.Version}}'; ufw version | head -1
  echo "== ufw status"; ufw status verbose
  echo "Now run from another machine: $0 scan <this-vps-public-ip>"
}

fix() {
  need_root
  local ifc; ifc="$(ext_if)"
  # Drop new connections arriving on the public interface before Docker's
  # own forwarding rules see them. Established traffic is unaffected.
  iptables -C DOCKER-USER -i "$ifc" -m conntrack --ctstate NEW -j DROP 2>/dev/null \
    || iptables -I DOCKER-USER -i "$ifc" -m conntrack --ctstate NEW -j DROP
  echo "== DOCKER-USER"; iptables -L DOCKER-USER -n -v
  echo "Re-run the scan from another machine; port ${PUBLIC_PORT} should now be closed/filtered."
}

probe() { # host port -> open|closed
  if timeout 3 bash -c "exec 3<>/dev/tcp/$1/$2" 2>/dev/null; then echo open; else echo closed; fi
}

scan() {
  local host="${1:?usage: $0 scan <vps-ip>}"
  echo "== scanning $host from $(hostname)"
  if command -v nmap >/dev/null; then
    nmap -Pn -p "22,${PUBLIC_PORT},${LOOPBACK_PORT}" "$host"
  fi
  local pub lo
  pub="$(probe "$host" "$PUBLIC_PORT")"; lo="$(probe "$host" "$LOOPBACK_PORT")"
  echo "port ${PUBLIC_PORT} (0.0.0.0 publish):   $pub"
  echo "port ${LOOPBACK_PORT} (127.0.0.1 publish): $lo"
  [[ "$lo" == closed ]] || echo "UNEXPECTED: loopback-published port is reachable"
  if [[ "$pub" == open ]]; then
    echo "RESULT: UFW 'deny incoming' did NOT block the Docker-published port."
  else
    echo "RESULT: Docker-published port is closed from outside."
  fi
}

cleanup() {
  need_root
  docker rm -f kh-scan-public kh-scan-loopback >/dev/null 2>&1 || true
  local ifc; ifc="$(ext_if)"
  iptables -D DOCKER-USER -i "$ifc" -m conntrack --ctstate NEW -j DROP 2>/dev/null || true
  echo "containers and DOCKER-USER rule removed (UFW left enabled)"
}

case "${1:-}" in
  server) server ;;
  fix) fix ;;
  scan) shift; scan "$@" ;;
  cleanup) cleanup ;;
  *) sed -n '2,15p' "$0"; exit 64 ;;
esac
