# ADR-0025: The assistant: checks, questions and approved plans

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

ADR-0004 sets the frame: deterministic runbooks first, an LLM second, and
AI that only produces typed `Plan` values. `kh-ai` and `kh-mcp` were empty.
This records how the assistant looks at the server, what may leave it, and
how a proposal becomes something that runs. App logs are written by
strangers (visitors, dependencies) and may try to steer a model.

## Options

When to call the LLM:

1. **By itself**, when an alert opens or the runbooks find nothing.
2. **Only when the owner asks a question.**

How a plan runs:

1. **Queue all its jobs at once.** Simple, but a failed step would not stop
   the next one.
2. **A runner that queues one job after the other.**

## Recommendation

Option 2 for both.

### Checks without the AI

- `kh-ai::runbooks` is a pure function over a snapshot the panel fills from
  its own databases, the last log lines of apps in trouble, and a DNS
  lookup of the apps' domains. It never calls the helper to change anything.
- It knows: out of memory, crash loops, apps that do not answer, answer with
  errors or listen on another port, failed deploys, full disks and volumes,
  high memory, databases that are down, failed backups and tasks, and
  domains that lead nowhere. An app gets one explanation, the most specific.
- Findings never quote a log line, only say in our words what it means.
- Failed certificates are not covered: the panel has no certificate state.
  A domain without DNS, the usual cause, is.

### Questions to the AI

- One adapter for OpenAI-compatible APIs (ADR-0004 option 1), with the
  owner's address, model and key. **No default model** until one is chosen
  with `crates/kh-ai/tests/eval.rs`.
- HTTPS to a public address only, resolved once and pinned, no redirects.
  So a model on the same server or in a private network does not work.
- The key is sealed under `api_key:<host>:<port>`: pointing Keelhost at
  another host never sends the old key there.
- The model gets typed read tools and `propose_plan`. No tool takes a
  command, a path, an address or a domain. 20 calls, 120 seconds, a daily
  token limit counted before each request, one run at a time.
- **What is sent**: the question, the findings, and what the tools return:
  app names, domains, sources, limits, names (not values) of environment
  variables, metrics, deployments and error messages. An error message can
  quote a line an app or database printed.
- **Logs stay on the server by default.** With the switch on, the model can
  read up to 200 lines of an app or build log. With it off, those tools do
  not exist for the model.
- **Redaction**, always: every value in the `secrets` table (environment,
  tokens, passwords, also a password inside a URL) is replaced wherever it
  appears; if one cannot be opened, nothing is sent. Then patterns for keys,
  tokens, credentials in URLs, query strings, e-mail and IP addresses. A last
  pass over the whole request replaces known values again.
- Each question stands alone; there is no conversation memory.

### Plans

- Steps are the existing `PlanStep`s: restart, redeploy, roll back, set
  memory, and set up the current domains again. The model cannot name other
  domains.
- Every request goes through one function that checks it against the server,
  when it is proposed and again when it is approved.
- The owner sees the steps in Keelhost's own words. The AI's summary is shown
  as a quote, and its text as plain text, never as Markdown or HTML, so it
  cannot load an image or hide a link.
- Approving needs a fresh second factor, whatever the risk, as the buttons
  for the same actions do. The request carries the hash of the plan that was
  shown, and the stored `kh_policy::Approval` binds hash, user, resources and
  time. A proposal is good for an hour.
- `PlanRunner` checks the approval, then queues one job at a time. A failed
  step ends the plan. The step and its job are written in one transaction, so
  a restart neither loses nor repeats it.

### Off

`keel ai off`, or the switch in Settings, sets one value that is read before
every request to the provider and before every step of a plan the AI
proposed. A job that already runs is finished. Turning it off needs no second
factor, turning it on does. The checks are not AI and keep working.

### MCP server

Not in this work. It needs tokens with scopes, their own page and a way to
reach a panel that listens on loopback only (ADR-0018). The tools here are
the ones it would offer; approval would stay in the panel.

Built since, with API tokens: [ADR-0036](0036-mcp-server.md).

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- `docs/threat-model/helper.md` said logs are never sent to the AI. They now
  are when the owner turns it on; task output still never is.
- Redaction can miss a short or unusual secret that Keelhost does not store.
- An environment value of 6 characters or more is removed even if it is
  harmless (`production`), which can make an answer vaguer.
- A redeploy in a plan fetches the source again, so it can bring in newer
  code. The step says so.
- The last 50 runs are kept in `state.db`, questions included, and are part
  of the encrypted backups.
- Tokens are counted from what the provider reports, or estimated on the
  high side. The provider's own spending limit is the better guard.
