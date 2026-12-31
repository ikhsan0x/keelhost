# Runbook: using the API from a script

Status: tested against a real panel process on one machine, without the root
helper. Not yet tried on a real server or from a CI service.

The panel's own pages use the same API. A script uses it with an **API token**,
which has only the rights you give it. Why it works this way is in
[ADR-0034](../adr/0034-api-tokens.md).

## Make a token

1. Open **Settings → API access** and press **New token**.
2. Name it after the script or machine that will use it. The audit log shows
   that name for every change it makes.
3. Choose what it may do, on which apps, and for how long (a year at most).
   Choose as little as the script needs: a deploy job needs only **Deploy** on
   its own app.
4. Copy the token. It is shown once. Keep it with the script's other secrets,
   such as GitHub's *Actions secrets*, never in Git.

One token per script: then you can revoke one without stopping the others.

## Reach the panel

The panel listens on `127.0.0.1:8470` of the server only.

An AI app such as Claude has its own way in: [mcp.md](mcp.md).

- **On the server itself**, such as from cron: call
  `http://127.0.0.1:8470/api/...`.
- **From another machine**: open an SSH tunnel first.

  ```sh
  ssh -fN -o ExitOnForwardFailure=yes -L 8470:127.0.0.1:8470 USER@SERVER
  ```

  Make an SSH key for this alone, and let it do nothing but the tunnel. In
  `~/.ssh/authorized_keys` on the server, put this in front of the key:

  ```
  restrict,port-forwarding,permitopen="127.0.0.1:8470" ssh-ed25519 AAAA... ci
  ```

  Whoever has that key reaches the panel's sign-in page and API, but gets no
  shell and no other port.

- **From anywhere, to deploy**: open the public address
  ([deploy-on-push.md](deploy-on-push.md)). Then `POST /api/apps/{slug}/deploy`
  and `GET /api/jobs/{id}` also work at `https://<that name>/api/...`, and
  nothing else does.

## Call it

Send the token in the `Authorization` header. This says what it may do:

```sh
curl -sS -H "Authorization: Bearer $KEELHOST_TOKEN" http://127.0.0.1:8470/api/token
```

Bodies and answers are JSON; times are Unix seconds. The panel describes the
whole API, with the right each endpoint needs, at `/api/openapi.json`. The same
file is in the repository as
[openapi.json](../../apps/web/src/lib/api/openapi.json).

### Deploy and wait for the result

Needs `deploy`. Works with `curl` and `jq`:

```bash
#!/usr/bin/env bash
set -euo pipefail
app=blog
api=http://127.0.0.1:8470/api
auth="Authorization: Bearer $KEELHOST_TOKEN"

job=$(curl -fsS -X POST -H "$auth" "$api/apps/$app/deploy" | jq .id)
while true; do
  sleep 5
  answer=$(curl -fsS -H "$auth" "$api/jobs/$job")
  case $(jq -r .state <<<"$answer") in
    succeeded) echo "deployed"; exit 0 ;;
    failed) jq -r .last_error <<<"$answer" >&2; exit 1 ;;
  esac
done
```

### Set an environment variable

Needs `configure`. It applies on the next deploy, and the value cannot be read
back:

```sh
curl -fsS -X PUT -H "Authorization: Bearer $KEELHOST_TOKEN" \
  -H "Content-Type: application/json" -d '{"value": "smtp.example.com"}' \
  http://127.0.0.1:8470/api/apps/blog/env/SMTP_HOST
```

## When it is refused

Every error is JSON with a fixed `error` and a `message` for people.

| Status | `error` | What to do |
| --- | --- | --- |
| 401 | `bad_token` | The token is wrong, was revoked or has ended. Make a new one |
| 401 | `unauthenticated` | No token arrived. Check the header and that the variable is set |
| 403 | `missing_right` | The message names the right. Rights cannot be added: make a new token |
| 403 | `other_app` | The token is for other apps, or its app was deleted and made again |
| 403 | `needs_all_apps` | This is about the whole server. Use a token for every app |
| 403 | `not_for_tokens` | Only possible in the browser |
| 403 | `forbidden` | A web page of another address sent it. Call the API from a program |
| 429 | `rate_limited` | More than 60 changes or 240 reads in a minute. Wait as long as `Retry-After` says |

## What a token can never do

Delete apps, databases or volumes, restore a backup, change the firewall, the
account, stored credentials or server settings, read the audit log, use the
assistant, and make or list tokens. These need you in the browser.

## If a token may have leaked

1. **Settings → API access → Revoke**, or **Revoke all**. It stops at once.
2. Look for its name in the **Audit log**: every change it made is there.
3. If it had **Configure** or **Data**, treat the environment variables and
   data of its apps as read, and replace those secrets.

`keel recover` also ends every token, and `keel restore` does not bring back
the ones in a backup. Changing your password does not end them.

## Rights and endpoints

Rights do not include each other. *That app*: a token for the app in the path
is enough. *Every app*: only a token for every app. *Any*: every token with the
right, and one for some apps gets only what belongs to them.

<!-- made by `UPDATE_OPENAPI=1 cargo test -p kh-api --test api` -->

### Every token

| Endpoint | Token for |
| --- | --- |
| `GET /api/jobs/{id}` | any |
| `GET /api/openapi.json` | any |
| `GET /api/token` | any |

### `read`

| Endpoint | Token for |
| --- | --- |
| `GET /api/alerts` | any |
| `GET /api/apps` | any |
| `GET /api/apps/{slug}` | that app |
| `GET /api/apps/{slug}/schedules` | that app |
| `GET /api/apps/{slug}/schedules/{id}/runs` | that app |
| `GET /api/backups` | every app |
| `GET /api/backups/snapshots` | every app |
| `GET /api/backups/volumes` | every app |
| `GET /api/images` | every app |
| `GET /api/jobs` | any |
| `GET /api/metrics/apps/{slug}` | that app |
| `GET /api/metrics/host` | every app |
| `GET /api/overview` | any |
| `GET /api/settings` | every app |
| `GET /api/volumes` | any |

### `logs`

| Endpoint | Token for |
| --- | --- |
| `GET /api/apps/{slug}/deployments/{id}/build-log` | that app |
| `GET /api/apps/{slug}/logs` | that app |
| `GET /api/apps/{slug}/schedules/{id}/runs/{run}` | that app |

### `deploy`

| Endpoint | Token for |
| --- | --- |
| `POST /api/apps/{slug}/deploy` | that app |
| `POST /api/apps/{slug}/deployments/{id}/rollback` | that app |

### `operate`

| Endpoint | Token for |
| --- | --- |
| `POST /api/apps/{slug}/restart` | that app |
| `POST /api/apps/{slug}/schedules/{id}/run` | that app |
| `POST /api/apps/{slug}/start` | that app |
| `POST /api/apps/{slug}/stop` | that app |
| `POST /api/backups/run` | every app |

### `configure`

| Endpoint | Token for |
| --- | --- |
| `POST /api/apps` | every app |
| `PUT /api/apps/{slug}` | that app |
| `PUT /api/apps/{slug}/auto-deploy` | that app |
| `PUT /api/apps/{slug}/cache` | that app |
| `PUT /api/apps/{slug}/database` | that app |
| `POST /api/apps/{slug}/database/grow` | that app |
| `PUT /api/apps/{slug}/domains` | every app |
| `DELETE /api/apps/{slug}/env/{name}` | that app |
| `PUT /api/apps/{slug}/env/{name}` | that app |
| `DELETE /api/apps/{slug}/git-access` | that app |
| `PUT /api/apps/{slug}/git-access` | that app |
| `POST /api/apps/{slug}/schedules` | that app |
| `DELETE /api/apps/{slug}/schedules/{id}` | that app |
| `PUT /api/apps/{slug}/schedules/{id}` | that app |
| `DELETE /api/apps/{slug}/volume` | that app |
| `PUT /api/apps/{slug}/volume` | that app |
| `POST /api/apps/{slug}/volume/grow` | that app |
| `PUT /api/apps/{slug}/web-protection` | that app |
| `POST /api/templates/wordpress` | every app |

### `data`

| Endpoint | Token for |
| --- | --- |
| `GET /api/apps/{slug}/database/dump` | that app |
| `POST /api/apps/{slug}/database/dump` | that app |
| `DELETE /api/apps/{slug}/files` | that app |
| `GET /api/apps/{slug}/files` | that app |
| `GET /api/apps/{slug}/files/content` | that app |
| `PUT /api/apps/{slug}/files/content` | that app |
| `POST /api/apps/{slug}/files/folder` | that app |
| `POST /api/apps/{slug}/files/rename` | that app |
| `GET /api/apps/{slug}/files/text` | that app |
| `PUT /api/apps/{slug}/files/text` | that app |

<!-- end -->
