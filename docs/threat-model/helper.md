# Threat model: keelhost-helper (phase 0)

Design assumption: at some point an attacker gains code execution in an app,
or compromises the `keelhost` panel process. The root helper must still be an
independent second control.

## Trust boundaries

```text
browser ──HTTPS──> keelhost (non-root) ──/run/keelhost/helper.sock──> keelhost-helper (root)
                                                                        │
                                                /run/caddy/admin.sock <─┘ (0600, caddy/root only)
app container ──(no access to /run/keelhost, not mounted)
```

## Threats and controls

| Threat | Control in the spike | Status |
| --- | --- | --- |
| Another local process sends commands to the helper | `SO_PEERCRED` + UID allowlist; socket 0660 group `keelhost`, created with umask 0177 | Done + tests |
| Compromised panel sends malicious arguments (0.0.0.0, metadata IP, path, shell) | Validated types in `kh-protocol`; no free-form address/path/command fields; helper invariants; dial target derived by the helper | Done + tests |
| Compromised panel hijacks another app's domain | Host conflict check against all routes before apply | Done + tests |
| Compromised panel overwrites routes not owned by Keelhost | Route id derived by the helper with the `kh-route-` prefix | Done + tests |
| Malformed/huge message crashes the helper or causes OOM | 64 KiB frame limit checked before allocation, `deny_unknown_fields`, `forbid(unsafe_code)`, proptest + 2 fuzz targets | Done; fuzzing not run for long yet |
| Slow peer blocks the helper | 5 s I/O timeout, max. 32 requests per connection | Done |
| Caddy admin API reached from a container/another process | Admin only on a 0600 Unix socket | Tested on Caddy 2.11.9: other users rejected |
| Malicious/malformed Caddy response | Small HTTP parser with a 1 MiB limit, fuzz target | Done |
| Compromised panel forges approval of a destructive operation | Passkey assertion over the operation hash, verified by the helper | Not yet (phase 4) |
| Compromised panel reads other containers' stats through `docker.stats` | The operation takes no arguments; the helper lists only containers with the `keelhost.managed` label and returns at most 128 samples, no names, env or labels | Done + tests (fake Docker only) |
| Privilege escalation through the helper's systemd unit | `CapabilityBoundingSet`, `RestrictAddressFamilies=AF_UNIX AF_NETLINK`, `SystemCallFilter=@system-service` | Unit written, not tested on a host yet |

## Out of scope for phase 0

Firewall/nftables, Docker, backups, the release chain and panel auth have
controls in the blueprint but no code yet.
