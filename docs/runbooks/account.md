# Runbook: signing in and getting back in

Status: checked in Chrome with a virtual passkey device on every pull request
that touches it (`tests/e2e/browser`). Not yet tried with a real phone,
Windows Hello or security key, nor `keel recover` on a real server.

## Second factors

Signing in always takes the password and one of these:

| Second factor | Signs in | Confirms risky actions |
| --- | --- | --- |
| Authenticator app | yes | yes |
| Passkey (fingerprint, face, PIN, security key) | yes, at the address it was made for | yes, at the same address |
| Recovery code | once each | no |

The authenticator app cannot be turned off, so a lost passkey never locks you
out. Everything below is in **Settings → Account security**.

## Add a passkey

1. Open the panel at `http://localhost:8470`, not `http://127.0.0.1:8470`:
   browsers offer no passkeys for IP addresses.
2. Name the device, press **Add a passkey**, and follow the browser.

A passkey works only at the address where you added it. If you open the panel
both at `localhost` and at a host name, add one at each.

## New phone

- You still have the old one: **Replace** the authenticator and scan the QR
  code with the new phone. The old one stops working when you confirm.
- The old one is gone: sign in with a passkey or a recovery code, then
  replace the authenticator within five minutes. After that the panel asks
  for a second factor again; a passkey will do, a recovery code will not, so
  sign in again with another code.
- Then make new recovery codes if you used some.

## Lost or stolen device

1. Remove its passkey.
2. **Sign out the others** under "Where you are signed in".
3. Change the password if the device may have stored it.
4. If the device held an API token, revoke it under **API access**. Changing
   the password does not end tokens ([api.md](api.md)).

## Locked out: `keel recover`

For a forgotten password, or when the authenticator, passkeys and recovery
codes are all gone. You need SSH access to the server.

1. On the server: `sudo -u keelhost keel recover`. This signs out every
   session, ends every API token, and prints a token that works once, for
   30 minutes. Running it again replaces the token.
2. Open `http://localhost:8470/recover` through the tunnel and paste it.
3. Choose a new password, scan the QR code and enter a code.
4. Save the new recovery codes.

The old password, authenticator, recovery codes and passkeys stop working when
you finish step 3, not before. If you think someone else is signing in as you,
finish it right away. Apps keep running throughout; scripts that used an API
token need a new one.

## Messages about your account

With an alert webhook set, the panel posts a message when a passkey is added or
removed, the authenticator, recovery codes or password change, someone signs
in with a recovery code, or the account is recovered. If that was not you, run
`keel recover`.

The audit log has every sign-in and change under **Sign-ins and accounts**
(actions that start with `auth.`). `auth.passkey_refused` names the passkey
and the reason, for example a counter that went backwards, which can mean a
copied key.
