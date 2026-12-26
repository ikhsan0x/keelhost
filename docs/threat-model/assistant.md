# Threat model: the assistant

Design assumption: the model can be wrong, and it can be steered by text an
attacker got into a log, an error message or a name. It must not be able to
change the server, and secrets must not reach the provider. Design:
[ADR-0025](../adr/0025-assistant.md).

## Trust boundaries

```text
owner ──question──> keelhost ──scrubbed text, HTTPS──> LLM provider
                       │  <──text, tool calls (untrusted)──┘
                       ├─ read tools: panel databases, log tail
                       └─ proposed steps ──check──> stored plan ──owner approves──> job engine ──> helper
```

## Threats and controls

| Threat | Control | Status |
| --- | --- | --- |
| Text in a log makes the model act | It has no tool that changes anything; `kh-ai` cannot depend on `kh-deploy` or `kh-protocol` (`cargo xtask lint-arch`); a plan is only stored | Done + tests |
| A steered model proposes a harmful plan and the owner approves it | Only five typed steps, none destroys data; no other domains, images or commands; the steps are shown in the panel's own words next to the AI's quoted summary; a fresh second factor for each approval window | Done + tests. Residual: a needless restart, redeploy or rollback |
| The plan changes between showing and running | The approval request carries the hash that was shown; the stored approval binds hash, user, resources and time and is verified before each step; the steps are checked against the server again | Done + tests |
| A secret reaches the provider | Every stored secret is replaced in the whole request, also inside other text; no request if one cannot be opened; patterns for unknown ones; environment values are never read by a tool | Done + canary tests. Residual: secrets under 6 characters, encoded ones, and unusual ones Keelhost does not store |
| Personal data of visitors reaches the provider | Logs only with a switch that is off by default; e-mail, IP addresses and query strings are replaced | Done + tests. Residual: names or other data in logs once it is on |
| The provider's address points inside (SSRF) | https only, every resolved address public, pinned, no redirects, no proxy; checked when saved and before each run | Done + tests |
| The API key goes to another host | Sealed under the provider's host and port; other keys are deleted when the provider changes; never returned or logged | Done + tests |
| The answer attacks the browser or leaks through a link | Rendered as text, never Markdown or HTML; control and direction characters removed; the CSP allows no other origin | Done + tests (not in a real browser) |
| Runaway costs | 20 tool calls, 120 seconds, one run at a time, a daily token limit checked before each request, `keel ai off` | Done + tests. Residual: a provider that reports too few tokens |
| Someone with a stolen session asks questions | Possible without a second factor: it costs tokens and reveals what the panel shows anyway. Approving, changing the provider and turning the AI on need one | By design |
