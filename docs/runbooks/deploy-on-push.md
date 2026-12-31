# Runbook: deploying right after a push

Status: tested with a real panel, helper and Caddy on one machine, and with
requests signed as each Git host documents it. Not yet tried on a real server
or with a real Git host calling.

Without this, automatic deploys find a new commit within 5 minutes. With a
webhook, the Git host tells Keelhost and the build starts within seconds. Why
it works this way is in [ADR-0035](../adr/0035-deploy-on-push.md).

## 1. Open the public address

The panel stays closed to the internet. This opens one name for webhooks and
for deploys with an API token, and nothing else.

1. Choose a name that no app uses, such as `hooks.example.com`.
2. Point it at the server with an A record (and AAAA). If you saved a
   Cloudflare token and the server's addresses in **Settings**, Keelhost does
   this.
3. **Settings → API access → Public address**: enter the name and press
   **Open address**.

Check it from your own computer. An answer in JSON comes from the panel:

```sh
curl -sS -X POST https://hooks.example.com/hooks/test
# {"error":"not_found","message":"not found"}
```

An empty 404 or a certificate error means that the name leads elsewhere or that
the certificate is not there yet.

## 2. Add the webhook

1. On the app's **Settings** tab, turn on **Deploy new commits automatically**.
2. Press **Set up a webhook**. The panel shows an address and a secret. The
   secret is shown once.
3. Enter both at your Git host:

| Host | Where | Secret goes in | Events |
| --- | --- | --- | --- |
| GitHub | Settings, Webhooks, Add webhook. Content type `application/json` | Secret | Just the push event |
| GitLab | Settings, Webhooks, Add new webhook | Secret token | Push events |
| Forgejo, Gitea, Codeberg | Settings, Webhooks, Add webhook, Forgejo or Gitea. Content type `application/json` | Secret | Push events |
| Bitbucket Cloud | Repository settings, Webhooks, Add webhook | Secret | Repository push |

Keep SSL verification on. GitHub sends a test at once; the app's page then says
when your Git host last called.

Push a commit. The deploy shows up on the app's page, and the audit log has
`app.auto_deploy` with the commit and `(webhook)`.

## Or: deploy from a CI job

For deploying only after your tests pass. Leave automatic deploys off.

1. Open the public address as above.
2. **Settings → API access → New token** with only **Deploy**, on this app.
   Save it as a secret of your CI, here `KEELHOST_TOKEN`.
3. Call it as the last step. GitHub Actions:

```yaml
- name: Deploy
  if: github.ref == 'refs/heads/main'
  env:
    KEELHOST_TOKEN: ${{ secrets.KEELHOST_TOKEN }}
  run: |
    curl -fsS -X POST -H "Authorization: Bearer $KEELHOST_TOKEN" \
      https://hooks.example.com/api/apps/blog/deploy
```

To fail the CI job when the deploy fails, use the script in
[api.md](api.md#deploy-and-wait-for-the-result) with
`api=https://hooks.example.com/api`.

The deploy takes the newest commit of the app's branch, which can be newer than
the one your CI tested.

## When it does not work

Git hosts keep a list of what they sent and what came back: *Recent Deliveries*
on GitHub, *Recent events* on GitLab.

| Answer | Meaning |
| --- | --- |
| 202 `accepted` | Keelhost looks at the branch. If nothing is deployed, the app's page says why under **Automatic deploys** |
| 200 `ignored` | The message says why: another branch, not a push, or automatic deploys are off |
| 400 | The body did not arrive within 10 seconds. The 5-minute check finds the commit |
| 403 | Wrong secret. Press **New secret** and enter both values again |
| 404 with JSON | The webhook was removed or replaced, or the address is closed |
| 404 without JSON | The name leads to this server, but the address is not open, or the path is wrong |
| 413 | The body is larger than 2 MiB. The 5-minute check finds the commit |
| 503 | Too many requests at once. The 5-minute check finds the commit |
| No answer | DNS, or ports 80 and 443 of the server or your provider's firewall |

- **A push was accepted but its commit is not deployed**: each commit is tried
  once. After a failed build or a rollback, Keelhost waits for the next commit.
  A stopped app stays stopped.
- **Several pushes, one deploy**: pushes during a build are deployed together
  after it.
- **"another program on this server uses port 8471"**: find it with
  `ss -ltnp | grep 8471`, stop it and restart the panel.

## Turning it off

- One app: **Remove webhook**, and delete it at the Git host.
- Everything: **Settings → API access → Public address → Close**. The panel
  stops answering there at once. Webhooks are kept for when you open it again.
