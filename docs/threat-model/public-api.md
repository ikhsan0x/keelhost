# Threat model: the public address

Code: `keelhost-helper` (`public_api`), `kh-api` (`public_api`, `push`),
`kh-deploy` (`auto_deploy`), `kh-secrets` (`hook`), `kh-store`
(`push_webhooks`). Decision: ADR-0035.

Closed until the owner opens it. Then anyone on the internet can send requests
to it.

| Threat | Control | Status |
| --- | --- | --- |
| The panel's pages or sign-in become reachable | Another listener with another router; Caddy passes on three kinds of requests; a test tries every endpoint of the OpenAPI document with the owner's cookie and with a token that has every right | Done + tests, also with a real Caddy |
| A compromised panel publishes itself or another service | The helper takes only a name; paths and port are its own constants; app routes cannot lead to 8470 or 8471 | Done + tests |
| Another program takes port 8471 and gets tokens | The panel holds the port while it runs; without it the address cannot be opened and an existing route is removed at the start | Done + tests |
| While the panel is stopped, a user of the server takes port 8471 | Not prevented; until the panel starts again, that program gets what is sent. Needs an account on the server | Residual risk |
| A forged webhook | Signature or secret, compared in constant time | Done + tests |
| A recorded webhook sent again | Only makes the panel ask the Git host, which has no new commit | Done + tests |
| A webhook that names another branch, commit or repository | Nothing in it decides what is deployed | Done + tests |
| Finding out which apps exist | A webhook's address has 128 random bits; for every wrong one the answer is the same; tokens keep their one answer for apps they are not for | Done + tests |
| A flood of requests | 16 at a time, apart from the panel's own port; bodies up to 2 MiB are read only for a known address and within 10 seconds | Done + tests |
| A flood keeps webhooks out | The 5-minute check finds the commits | By design |
| A flood keeps Caddy, and so the apps, busy | As for every site on the server; not limited per address | Residual risk |
| Many builds | One look at a time for an app, one deploy per commit, and one waiting deploy | Done + tests |
| A leaked webhook secret | Can only make the panel look, 6 times a minute; a new one is one click | Done |
| Reading webhook secrets from a copy of the database | Sealed with the master key; shown once; the assistant removes them from what it sends | Done + tests |
| Tokens or signatures in the clear | Caddy passes on HTTPS only | Done + tests with a real Caddy |
| A stolen session opens the address | Needs a second factor from the last five minutes; the owner is told through the alert webhook and the audit log | Done + tests |
