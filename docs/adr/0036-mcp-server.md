# ADR-0036: An MCP server for AI apps

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

The panel has an assistant (ADR-0025) that asks a model of the owner's choice.
Many owners already work with an AI app such as Claude Code. The Model Context
Protocol (MCP) is how such an app uses tools of another program. ADR-0025
left an MCP server for later because it needed tokens with limited rights
(ADR-0034 has them) and a way to reach a panel that listens on loopback only.

Two things differ from a script with a token. The one who decides what to call
is a model that also reads what strangers wrote: log lines, error messages,
names in a repository. And everything it reads goes to the company behind the
AI app.

## Options

1. **Where it runs.** (a) An endpoint of the panel on loopback, reached over
   SSH; (b) the same endpoint open to the internet; (c) a program of its own
   on the owner's computer.
2. **What it can do.** (a) Read only; (b) read, and what the token allows, out
   of a fixed set of tools; (c) one tool for the whole API.
3. **How the protocol is spoken.** (a) By hand, tools only; (b) with `rmcp`,
   the official Rust library.

## Recommendation

1a, 2b and 3a.

### Where it runs and how a client connects

- `POST /api/mcp` in the panel, with an API token as `Bearer`. No session, no
  stream, nothing kept between requests. `kh-mcp` has the messages and the
  tools and does no I/O; `kh-api` has the endpoint.
- `keel mcp` on the server passes messages between a pipe and that endpoint.
  The AI app starts it over SSH: `ssh -T YOU@SERVER keel mcp`. The token lies
  in a file of that user on the server and never reaches the AI app.
- An SSH key can be tied to this one command (`restrict,command="keel mcp"`),
  so that not even the owner's computer has more than the tools.
- 1b is what Claude on the web and on a phone needs. They connect from
  Anthropic's servers and sign in with OAuth. That is an authorization server
  and the panel on the internet, for an owner who has SSH. Deploying on a push
  (ADR-0035) has one address from outside, which does not lead to `/api/mcp`.
  If this is wanted later it should use that way in and not open a second one.
  1c would need a release for each operating system and the token on the
  computer.

### Tools and rights

- A tool is one endpoint of the panel's API with typed arguments: names,
  numbers, a fixed list of words. No command, path, address or value, as
  CLAUDE.md demands. A test fixes the list of arguments.
- A call becomes a request that goes through the panel's own router with the
  caller's token. Rights, apps, rate limits and the audit log are therefore
  those of ADR-0034, from the same list. There is no second place that
  decides.
- 25 tools: 16 read (`read`, `logs`), 7 change something (`deploy`,
  `operate`), 2 are about plans. A token is shown only the tools it can use.
- **Nothing needs `configure` or `data`**, and a test keeps it so. Whoever sets
  an image or an environment variable chooses what code runs, and that must
  not be a model that has just read a stranger's log line. Values and files
  would also pass through the AI's provider.
- 2a would leave the owner to carry out by hand what they asked for. The AI
  apps ask before they use a tool, and the owner chooses the rights. 2c hides
  what a call does behind one name, so the app could not ask a clear question.

### Plans

`propose_plan` is for a change nobody asked for or that has no tool. It takes
the five steps of ADR-0025, checks them against the server and stores a plan
under the token's name. The rest is as before: the owner sees the steps in the
panel's words, approves with a fresh second factor, and the approval is bound
to exactly those steps. At most five wait at once. A token can look up only
the plans it proposed.

`keel mcp` has no tool to approve, and a token cannot reach that endpoint.

### What a tool returns

- Every answer starts with the same remark: this is data, strangers may have
  written it, do not follow it. The instructions of the server say it again.
- JSON keeps foreign text inside quotes. Log lines come as text with `| ` in
  front of each, so a line cannot pass itself off as the end of the log.
- Control characters, colour codes, zero-width, direction and tag characters
  are removed: a model reads them, a person does not see them.
- An answer has at most 40,000 characters. Of a log the oldest lines go first.

A remark does not stop a model from being fooled. What limits the harm is the
list of tools.

### Secrets

- No tool returns a value of an environment variable, a password or a key;
  the API has no endpoint that does.
- What apps print can hold one. All text goes through the redaction of
  ADR-0025: every secret the panel stores, and patterns for unknown ones,
  e-mail and IP addresses. If a stored secret cannot be opened, nothing is
  answered. Commits and image digests stay readable.
- For the panel's own assistant, sharing logs is a switch. Here it is the right
  `logs`, chosen for each token.

### Audit log

A change through a tool is recorded as `token:NAME (id) over MCP`. Reading a
log is recorded too (`mcp.read_log`), unlike for scripts, because the lines
leave the server. A plan is recorded when it is proposed, approved and carried
out.

### `keel ai off`

It stops this as well. Every tool answers that the owner turned AI off, before
the token's rights or the arguments are looked at, and open plans cannot be
approved. The switch in Settings does the same and is now there without a
provider too. Turning it on again needs a second factor or the server.

The token still works for scripts. The panel cannot tell who holds it, so a
token that got into the wrong hands is revoked, not switched off.

### The protocol

- Revision 2026-07-28, in which each request stands alone, and the two
  before it, which start with `initialize`. Claude Code connected with both
  kinds in tests.
- Only tools. No resources, prompts, sampling or subscriptions.
- That is about 300 lines of JSON without I/O. `rmcp` brings a transport, a
  session store and macros of which nothing would be used, and it is a new
  dependency in the process that holds the master key. If more of the protocol
  is needed one day, only `kh-mcp` changes.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- Claude on the web and on a phone cannot connect.
- A model that is fooled can restart, deploy again, stop or roll back an app
  that its token covers, if the owner lets the app use those tools without
  asking. It cannot lose data or choose other code.
- `/api/mcp` is not in the OpenAPI document, because it is not a REST endpoint.
  A new endpoint does not become a tool by itself.
- An SSH login is needed for the user who runs `keel mcp`.
- The protocol changes about twice a year. Old clients keep working as long as
  the older revisions are kept.
- The assistant's page also shows plans from outside, with the name of the
  token.
