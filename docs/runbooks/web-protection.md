# Runbook: web protection of an app

What Caddy does before a request reaches an app. The design is in
[ADR-0029](../adr/0029-web-protection.md). You change it on the app's page
under **Settings > Web protection**; it applies right away, without a
deploy.

## Hide secret files and add security headers

On by default. An app from an older Keelhost gets it with its next deploy, or
when you press **Save web protection**.

- `.env`, `.git` and similar files get a 404 in every folder.
- Browsers are told to use HTTPS only for this host (for half a year) and
  not to guess file types. An app that sends these headers itself keeps its
  own.

Turn it off for an app that shows such files on purpose, like a Git web
interface.

## Who can open this app

Empty: everyone. Otherwise only the addresses and networks you list, for
example your office or VPN. Everyone else gets a 403.

- Your own address at home may change. If you lock yourself out of an app,
  change the list in the panel; the panel itself is never affected.
- With Cloudflare's proxy on for the domain (orange cloud), the server sees
  Cloudflare's addresses and refuses everyone. Turn the proxy off, or use
  Cloudflare Access instead.
- Certificates keep working. A webhook or an uptime check from outside does
  not: add its addresses.

## Check it

```sh
curl -sI https://blog.example.com/ | grep -i strict-transport
curl -s -o /dev/null -w '%{http_code}\n' https://blog.example.com/.env   # 404
```

The same against a real Caddy on a test machine:

```sh
packaging/caddy/build-caddy.sh /tmp/caddy
KEELHOST_TEST_CADDY=/tmp/caddy/caddy \
  cargo test -p keelhost-tests --test real_caddy -- --ignored
```
