# Threat model: AI apps over MCP

Design assumption: the model can be wrong, and text that an attacker got into
a log, an error message or a name can steer it. What it reads leaves the
server. Design: [ADR-0036](../adr/0036-mcp-server.md). It builds on
[API tokens](api-tokens.md) and [the assistant](assistant.md).

## Trust boundaries

```text
AI provider <──> AI app ──SSH──> keel mcp ──token, loopback──> keelhost /api/mcp
 (untrusted)   (owner's PC)   (owner's user)                      │
                                    tool = one API request with the same token
                                                                  ▼
                                    access list ──> handler ──> job engine ──> helper
                                    plan ──> owner approves in the panel
```

## Threats and controls

| Threat | Control | Status |
| --- | --- | --- |
| Text in a log makes the model act | No tool deletes, restores, changes settings, sets code or opens files; tools that change something need `deploy` or `operate`, and are marked so that the AI app asks first | Done + tests. Residual: a needless deploy, rollback, restart or stop, if the owner gave those rights and lets the app use them without asking |
| Foreign text passes for something the server or the owner said | A remark before every answer, text inside JSON quotes, a mark before each log line, invisible characters removed | Done + tests. Residual: a model can be fooled all the same |
| A tool reaches more than its token allows | A tool's request goes through the API's own list with the same token; a test calls every tool with a token for one app and looks for the other's name | Done + tests |
| Arguments reach a path, a query or a shell | App names are parsed, the rest are numbers, switches and fixed words; unknown arguments are refused | Done + tests |
| A new tool opens code or data to a model | A test fails when a tool needs `configure` or `data`, or has an argument that is not in the list; `kh-mcp` cannot depend on `kh-deploy` or `kh-protocol` (`cargo xtask lint-arch`) | Done + tests |
| A steered model proposes a harmful plan | Five typed steps, checked against the server, shown in the panel's words, approved in the panel with a fresh second factor, five at most, void after an hour | Done + tests |
| The model approves its own plan | No tool and no token can approve | Done + tests |
| A secret reaches the AI's provider | Values are never returned; stored secrets and known patterns are removed from all text, errors included; no answer if one cannot be opened | Done + canary tests. Residual: secrets under 6 characters, encoded ones, and unusual ones Keelhost does not store |
| Personal data of visitors reaches the provider | Logs need a right of their own, off by default; e-mail, IP addresses and query strings are replaced; each reading is in the audit log | Done + tests. Residual: names or other data in logs |
| The AI app gets hold of the token and uses the API directly, without the limits here | With `keel mcp` it stays on the server in a file with mode 0600. The token still has only its rights | Done + tests. Residual: with the HTTP address the token is on the owner's computer |
| The AI app uses the owner's SSH key to open a shell | The guide has a key that can run only `keel mcp` | Documented; tried with a real SSH server |
| A web page in the owner's browser calls the endpoint | A token is needed, and requests that a browser marks as sent by another page are refused | Done + tests |
| The endpoint becomes reachable from the internet through the public address (ADR-0035) | That address has a router of its own, without `/api/mcp` | Done + tests |
| Another program on the server takes the panel's port while it is down and gets the token | Not prevented; the same holds for every script that uses a token on the server | Residual risk |
| Nobody notices what the AI did | Changes, plans and log reading are in the audit log as `token:NAME (id) over MCP` | Done + tests |
| The owner wants it to stop | Revoke the token, or `keel ai off`, which is checked before each call | Done + tests |
| A model in a loop fills the job queue | The limits of each token: 60 changes and 240 reads a minute, a tool call counting as one request to the endpoint and one behind it | Done + tests |
