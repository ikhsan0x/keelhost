# Security policy

Please report vulnerabilities privately through GitHub Security Advisories
("Report a vulnerability" on the repository's Security tab). Do not open a
public issue.

Target fix times after a report is confirmed:

| Severity | Target |
| --- | --- |
| Critical | 72 hours |
| High | 14 days |
| Medium / Low | next regular release |

Areas we treat as critical by default: `keelhost-helper`, `kh-protocol`,
authentication and sessions, secret storage, and anything that changes the
firewall or Caddy routing.
