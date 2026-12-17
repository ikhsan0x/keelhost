# Runbook: Docker vs UFW port scan (phase 0 spike)

Goal: prove on a real 1 GB VPS that (1) a port published by Docker on
`0.0.0.0` gets past UFW "deny incoming", and (2) the Keelhost fix closes it:
publish only on `127.0.0.1` plus a drop rule in the `DOCKER-USER` chain.

This spike has not been run yet; it needs a real VPS and a second machine to
scan from.

## What you need

- A fresh, disposable VPS: Ubuntu 24.04, 1 GB RAM, public IP. Do not use a
  production server; the script changes UFW and iptables.
- Docker installed (`curl -fsSL https://get.docker.com | sh`).
- A second machine outside the VPS (a laptop) with `bash`, ideally also `nmap`.
- The script: `tests/security/docker-ufw-portscan.sh` (copy it to both machines).

## Steps

1. On the VPS, as root: `./docker-ufw-portscan.sh server`
   Turns on UFW (deny incoming, allow 22) and starts two nginx containers:
   port 18080 published on `0.0.0.0`, port 18081 on `127.0.0.1`.
2. From the laptop: `./docker-ufw-portscan.sh scan <vps-ip>`
   Expected according to the Docker documentation: 18080 **open** despite the
   UFW deny, 18081 closed.
3. On the VPS: `./docker-ufw-portscan.sh fix`
   Adds `iptables -I DOCKER-USER -i <public-iface> -m conntrack --ctstate NEW -j DROP`.
4. From the laptop, scan again. Expected: 18080 closed/filtered.
5. On the VPS: `./docker-ufw-portscan.sh cleanup`, then delete the VPS.

## What to record

Paste into ADR-0006 (the Decision section) or into an issue:

- Docker and UFW versions (printed by step 1).
- Scan output from steps 2 and 4.
- Whether any legitimate traffic was also blocked (e.g. a container that
  needs inbound connections from outside — there should be none, because
  public traffic goes through Caddy on the host).

## Notes

- In the Keelhost implementation, the helper writes this rule through nftables
  (not manual `iptables`) and rejects `ports: 0.0.0.0:*` in preflight.
- This will also become a per-release E2E test (`tests/e2e/`).
