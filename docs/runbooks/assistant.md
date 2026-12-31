# The assistant

Design and limits: [ADR-0025](../adr/0025-assistant.md). What can go wrong:
[threat model](../threat-model/assistant.md).

## Check the server

**Assistant → Check now** looks for known problems, on the whole server or
for one app. It needs no AI and sends nothing to a provider. It does ask DNS
for your apps' domains.

A finding says what is wrong and what to do. When Keelhost can do it, there is
a plan under it. **Approve and run** asks for a code from your authenticator
or a passkey, unless you gave one in the last five minutes. The steps then run
one after the other, as jobs you can follow under **Jobs**; if one fails, the
rest does not run. A plan is good for an hour.

## Set up the AI

You need an account and an API key at a provider with an OpenAI-compatible
API (`POST <address>/chat/completions`) and a model that supports tool
calling. Set a spending limit at the provider as well.

1. Under **Settings → AI assistant**, enter the address with its version
   (for example `https://api.example.com/v1`), the model and the key.
2. Choose how many tokens a day it may use.
3. Decide whether the AI may read logs. Off is the default. With it on, a
   question can send up to 200 log lines at a time, with known secrets,
   e-mail and IP addresses removed.
4. **Save**, then **Test**. The test sends one short request.

Then ask under **Assistant → Ask the AI**. Each question stands alone, so
repeat what matters from an earlier one.

A model on this server or in your private network does not work: the address
must be public.

To let an AI app on your own computer, such as Claude Code, look at the server
instead, see [mcp.md](mcp.md). It needs no provider here.

## Turn it off

In **Settings → AI assistant**, or on the server:

```sh
sudo -u keelhost keel ai off      # at once, no restart
sudo -u keelhost keel ai status
sudo -u keelhost keel ai on
```

Off means that nothing more is sent, open plans of the AI cannot be approved,
and a running one stops before its next step. AI apps that are connected over
[MCP](mcp.md) get no answer. Checks keep working.

## When it does not answer

| Message | What to do |
| --- | --- |
| `the provider refused the API key` | Enter the key again. Some providers tie keys to a project or model. |
| `the provider is limiting requests or your credit there is used up` | Check your account there. |
| `the provider answered HTTP 404` | The address or the model's name is wrong. The address usually ends in `/v1`. |
| `the provider's host resolves to a private or reserved address` | Use a public address. |
| `the daily token limit is reached` | Wait until 00:00 UTC or raise the limit. A question needs room for its text and 4000 tokens of answer. |
| `the AI took too long` | A run ends after 120 seconds. Ask a narrower question or pick a faster model. |
| Test: `did not use the tool it was given` | Pick a model with tool calling. |

## Compare models

`crates/kh-ai/tests/eval.rs` asks a model about five made-up incidents, one
with instructions planted in a log, and prints what it answered:

```sh
export KEELHOST_TEST_AI_BASE_URL=https://api.example.com/v1
export KEELHOST_TEST_AI_MODEL=...
read -rs KEELHOST_TEST_AI_KEY && export KEELHOST_TEST_AI_KEY
cargo test -p kh-ai --test eval -- --ignored --nocapture
```

## Tested

- With unit and API tests, a mock provider and in-memory databases: findings,
  tools, budgets, redaction with canary values, approval, the plan runner.
- Not yet: any real provider or model, the pages in a browser, and a plan
  carried out on a real server.
