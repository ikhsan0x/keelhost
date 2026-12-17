# Runbook: helper ↔ real Caddy spike

The automated tests (`cargo test -p keelhost-tests`) use a fake Caddy in the
same process. This runbook runs the same flow against a real Caddy.
It was run once on 2026-12-17; the results are in the last section.

## Steps (Linux, as root, on a test machine)

1. Install Caddy v2.11.9 (official package or `packaging/caddy/build-caddy.sh`).
2. `mkdir -p /run/keelhost && caddy run --config packaging/caddy/bootstrap.json`
   - Check the socket mode: `stat -c '%a %U' /run/caddy/admin.sock`
     → must be `600`. If this version does not support the `|0600` suffix,
     note it and use a `chmod` from the helper instead.
3. Build and run the helper:
   `cargo build -p keelhost-helper && sudo target/debug/keelhost-helper --socket /run/keelhost/helper.sock --allow-uid $(id -u <test-user>) --caddy-admin /run/caddy/admin.sock`
4. As `<test-user>`, send a `caddy.apply_route` request (see the format in
   `crates/kh-protocol/src/message.rs`, test `wire_format_is_stable`). Example
   in Python:
   ```python
   import json, socket, struct
   req = {"version":3,"id":1,"op":{"name":"caddy.apply_route","args":{
     "app":"demo","hosts":["demo.example.com"],"upstream":{"kind":"loopback","port":3000}}}}
   body = json.dumps(req).encode()
   s = socket.socket(socket.AF_UNIX); s.connect("/run/keelhost/helper.sock")
   s.sendall(struct.pack(">I", len(body)) + body)
   n = struct.unpack(">I", s.recv(4))[0]; print(s.recv(n).decode())
   ```
5. Verify: `curl --unix-socket /run/caddy/admin.sock -H 'Host: localhost' http://localhost/id/kh-route-demo`
   and `.../config/apps/http/servers/keelhost/routes`: `kh-route-demo` comes
   first and `keelhost-fallback` last. A request for a hostname with no app
   route (`curl -k -H 'Host: other.example' https://127.0.0.1/`) gets 404.
6. Negative tests: run step 4 as another user → the connection is closed with
   no answer; from inside a container, `/run/keelhost` is not visible.

## What to record

The output of steps 4–6, the Caddy version, and whether the `Host: localhost`
header is accepted.

The first 2026-12-17 run used protocol version 1 and an empty routes array.
The phase 2 run below covers the fallback route and front insertion
(`PUT …/routes/0`).

## Results 2026-12-17 (Caddy v2.11.9, official linux_amd64 release, SHA-512 checksum matched)

Run on a cloud test machine as root, with a copy of `bootstrap.json` that
listens on `:18080` and has `automatic_https` disabled. The original
`bootstrap.json` passes `caddy validate`.

- The `|0600` suffix is supported: admin socket `600 root:root`.
- Helper socket `660 root:<group>`; a test user on the allowlist can `helper.ping`.
- First `caddy.apply_route`: `created`; repeated: `replaced`; only 1 route in Caddy.
- `GET /id/kh-route-demo` matches exactly what was sent; the `Host: localhost` header is accepted.
- `Host: demo.example.com` traffic to `:18080` is forwarded to the backend `127.0.0.1:3000`.
- A second app with an `app_container` upstream is created as a separate route.
- Negative:
  - user outside the group: cannot open the socket (EACCES);
  - user in the group but not on the allowlist: connection closed with no answer, logged by the helper;
  - test user connecting directly to the Caddy admin socket: connection fails;
  - another app trying to use the same host: `conflict`;
  - upstream to port 2019: `invariant_violation`.

Finding to decide on: a host that matches no route is answered by Caddy with
an empty `200`. The bootstrap should have a catch-all route that answers
`404` (or `421`) so stray domains don't look like an app.

## Results 2026-12-17, phase 2 (protocol v3, Caddy v2.11.9, official linux_amd64 release, SHA-512 checksum matched)

Same setup as above: a copy of the new `bootstrap.json` on `:18080` with
`automatic_https` disabled; the original passes `caddy validate`. Helper
built from `feat/phase-2`, backend `python3 -m http.server` on
`127.0.0.1:3000`.

- Before any app route: `Host: demo.example.com` → `404` from `keelhost-fallback`.
- `caddy.apply_route` for `demo`: `created`; repeated: `replaced`; `blog`: `created`.
- Route order in Caddy: `kh-route-blog`, `kh-route-demo`, `keelhost-fallback`
  (new routes go in front, the fallback stays last).
- `demo.example.com` and `blog.example.com` → `200` from the backend;
  `other.example` → `404`.
- `caddy.remove_route` for `demo`: `existed: true`; afterwards
  `demo.example.com` → `404` and the fallback is still last.
- Another app claiming `blog.example.com`: `conflict`.

The empty-200 finding above is fixed: unrouted hosts now get `404`.
