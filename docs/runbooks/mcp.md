# Connecting Claude to your server

An AI app such as Claude Code or Claude Desktop can look at your server and
deploy, restart or roll back apps, with an API token that you make for it. It
connects over SSH: no port is opened, and the token stays on the server.

Design and limits: [ADR-0036](../adr/0036-mcp-server.md). What can go wrong:
[threat model](../threat-model/mcp.md).

You need an SSH login on the server that works with a key. It does not have
to be root.

## 1. Make a token

Under **Settings → API access → New token**, name it after the AI app (the
audit log shows that name) and choose:

- **Read** to see apps, jobs, metrics, alerts and backups. Always needed.
- **Logs** to read what apps and builds print. The lines go to the company
  behind the AI app. Known secrets, e-mail and IP addresses are removed, but
  names or other data of your visitors may be in them.
- **Deploy** and **Operate** only if it should be able to change something by
  itself. Without them it can still propose a plan that you approve in the
  panel.

**Configure** and **Data** do nothing here, so leave them off. Choose single
apps if it is only for those.

## 2. Put the token on the server

On the server, as the user you log in with over SSH:

```sh
keel mcp token
```

Paste the token. It is checked and stored in `~/.config/keelhost/mcp-token`,
which only that user can read. To change it, run the command again.

## 3. Connect the app

**Claude Code**, on your own computer:

```sh
claude mcp add --scope user keelhost -- ssh -T YOU@SERVER keel mcp
```

`/mcp` in Claude Code shows whether it is connected.

**Claude Desktop**: open **Settings → Developer → Edit Config**, add this, and
start the app again:

```json
{
  "mcpServers": {
    "keelhost": {
      "command": "ssh",
      "args": ["-T", "-o", "BatchMode=yes", "YOU@SERVER", "keel", "mcp"]
    }
  }
}
```

Log in once with `ssh YOU@SERVER` in a terminal before, so that the server's
key is known. An app cannot ask you for a passphrase: a key that has one must
be loaded in your SSH agent.

Other apps that start MCP servers with a command work the same way. **Claude
on the web and on a phone cannot connect yet**: they reach servers over the
internet, and the panel is not on it.

Then ask, for example: *"What is running on my server, and is anything
wrong?"*

## A key that can do only this

With your usual SSH key, an AI app that can run commands on your computer can
also open a shell on the server. Give it a key of its own if you do not want
that. On your computer:

```sh
ssh-keygen -t ed25519 -f ~/.ssh/keelhost-ai -N '' -C keelhost-ai
```

On the server, add the line from `~/.ssh/keelhost-ai.pub` to
`~/.ssh/authorized_keys`, with this in front of it:

```
restrict,command="keel mcp" ssh-ed25519 AAAA... keelhost-ai
```

That key gets no shell, no port and no other command. Name it in
`~/.ssh/config` on your computer, then use `keelhost-ai` in place of
`YOU@SERVER` above:

```
Host keelhost-ai
  HostName SERVER
  User YOU
  IdentityFile ~/.ssh/keelhost-ai
  IdentitiesOnly yes
  BatchMode yes
```

This limits only the new key. An app that can run commands on your computer
can still use your usual key when that has no passphrase or is loaded in your
SSH agent.

## What it can do

It sees only the tools its token has the right for. Claude asks you before it
uses a tool, unless you allowed that tool for good. Do that for the ones that
only read, not for deploying, rolling back, restarting or stopping.

<!-- made by `UPDATE_OPENAPI=1 cargo test -p kh-api --test api` -->

| Tool | What it does | Right | Token for |
| --- | --- | --- | --- |
| `get_access` | What this connection may do | any | any |
| `get_job` | Show a job | any | any |
| `get_overview` | Server overview | `read` | any |
| `list_apps` | List apps | `read` | any |
| `get_app` | Show an app | `read` | any |
| `get_server_metrics` | Server metrics | `read` | every app |
| `get_app_metrics` | App metrics | `read` | any |
| `list_alerts` | List alerts | `read` | any |
| `list_volumes` | List volumes | `read` | any |
| `get_backups` | Show backups | `read` | every app |
| `list_jobs` | List jobs | `read` | any |
| `list_schedules` | List schedules | `read` | any |
| `list_schedule_runs` | List runs of a schedule | `read` | any |
| `propose_plan` | Propose a plan to the owner | `read` | any |
| `get_plan` | Show a proposed plan | `read` | any |
| `get_app_logs` | Read app logs | `logs` | any |
| `get_build_log` | Read a build log | `logs` | any |
| `get_schedule_output` | Read the output of a scheduled run | `logs` | any |
| `deploy_app` | Deploy an app | `deploy` | any |
| `roll_back_app` | Roll back an app | `deploy` | any |
| `restart_app` | Restart an app | `operate` | any |
| `stop_app` | Stop an app | `operate` | any |
| `start_app` | Start an app | `operate` | any |
| `run_schedule` | Run a scheduled task now | `operate` | any |
| `run_backup` | Back up now | `operate` | every app |

<!-- end -->

A token for some apps sees and changes only those. It cannot create or delete
apps, change settings, domains or environment variables, see their values,
open files or databases, restore a backup, or touch the firewall, your account
and stored credentials.

### Plans

For a change you did not ask for, the AI can propose a plan of up to five
steps: restart, deploy again, roll back, change the memory limit, or set up
the domain's route again. It waits under **Assistant** in the panel, where you
approve it with a code or passkey, or dismiss it. It cannot be approved from
the chat. After an hour it is void.

## See what it did

**Audit log**: every change and every log it read is there as
`token:NAME (id) over MCP`. A plan is recorded when it is proposed and when
you approve it. Other reading is not recorded; **Settings → API access** shows
when the token was last used.

## Turn it off

- **One app**: **Settings → API access → Revoke**. It stops at once.
- **Every AI**: **Settings → AI assistant → Turn AI off**, or
  `sudo -u keelhost keel ai off`. Every tool then answers that you turned it
  off, and open plans cannot be approved.

`keel ai off` stops AI features, not API tokens. If you think that the token
itself has leaked, revoke it.

## Without `keel mcp`

If you have the SSH tunnel to the panel open anyway, Claude Code can use the
panel's own address:

```sh
claude mcp add --transport http keelhost http://127.0.0.1:8470/api/mcp \
  --header "Authorization: Bearer keelhost_..."
```

The token is then in a file on your computer, where the AI app can read it and
use it with the API directly, outside the limits on this page. Prefer SSH.

## When it does not work

| What you see | What to do |
| --- | --- |
| The app says that the connection was closed | Run `ssh -T YOU@SERVER keel mcp` in a terminal. It should wait without printing anything but one hint. If it asks for a password or passphrase, set up a key first |
| Messages that are not JSON | A file such as `~/.bashrc` on the server prints something for every login. Let it print only in interactive shells, or use a key of its own |
| `reading .../mcp-token` | Run `keel mcp token` on the server as the same user |
| `this API token is unknown, was revoked or has expired` | Make a new one and run `keel mcp token` on the server |
| `the Keelhost panel does not answer` | `systemctl status keelhost` on the server |
| `this version of the panel has no MCP endpoint` | The panel is older than `keel`. Run `sudo keel update` |
| A tool is missing | The token has no right for it, or is for some apps only. Rights cannot be added: make a new token |
| `The owner turned the AI features of this server off` | `sudo -u keelhost keel ai on` |

## Tested

- With API tests, for every tool: rights, other apps, secrets with canary
  values, planted instructions in a log, the audit log, `keel ai off`.
- With a real panel process on one machine: Claude Code 2.1.358 connected to
  the panel's address, and the official MCP client library through a real SSH
  server with the restricted key, in the current and the earlier protocol. The
  key gave no shell and no port.
- In Chrome, in CI: a plan proposed through `keel mcp` shows up under
  **Assistant** and can be dismissed.
- Not yet: a conversation in which Claude uses the tools, Claude Desktop, a
  real server with real deploys, and Windows.
