# ADR-0020: Access to private Git repositories

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

Apps and static sites could only come from public repositories (ADR-0010).
A private one needs a secret that the panel hands to Git, for deploys and
for the check for new commits (ADR-0018). ADR-0010 locks the clone down:
https only, the address checked and pinned, no redirects, a cleared
environment. Whatever opens a private repository should not undo that, and
the secret must not reach a log, the UI or the helper (ADR-0009).

## Options

1. **An access token over HTTPS.** GitHub fine-grained tokens, GitLab deploy
   or project tokens, Bitbucket repository tokens and Gitea/Forgejo tokens
   can all be limited to reading, and most to one repository. The clone
   stays exactly as it is. The owner makes the token on the host and
   pastes it once. Tokens usually expire.
2. **An SSH deploy key.** The panel makes the key pair, so no secret is
   ever pasted, a key opens one repository and does not expire. But it adds
   a second transport with its own program, host keys that must be known
   or trusted on first use, a private key in a file while Git runs, and a
   new way to pin the checked address.
3. **A GitHub App.** Short-lived tokens and a list of repositories to pick
   from. GitHub only, and the panel is not reachable from the internet for
   the sign-in to come back to (ADR-0018).

## Recommendation

Option 1. Option 2 can be added next to it later.

- **One token per app and host.** It is sealed with the master key in the
  scope `git:<app>` under the name `<host>:<port>`, both part of the
  encryption's associated data. An app that is pointed at another host has
  no token there, and changing the source to another host deletes the old
  one. Otherwise anyone allowed to edit an app could send its token to a
  server of their own. Another repository on the same host keeps it.
- **How Git gets it.** As `http.<repository URL>.extraHeader` in the
  `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_0` and `GIT_CONFIG_VALUE_0` variables
  of the one `git clone` or `git ls-remote` process. So it is not on the
  command line, not in a file, not in the checkout's `.git/config`, and Git
  sends it to that repository only. The step after the clone does not get
  it. TLS checks and "no redirects" stay as they were.
- **Never shown again.** The API takes the token and returns only the host
  and when it was saved. The audit log names the host. Text from Git that
  is shown or stored has the token and its Base64 form removed, because a
  host can repeat in an error what it was sent. A URL with a user name or
  token in it is refused without repeating it.
- **Tried before it is saved.** Saving asks the host for the branch with
  the new token. A refusal is an error and nothing is stored. Saving and
  removing need a recent second factor (`Medium`), as environment
  variables do; so does creating an app with a token.
- **User name.** Optional. GitHub, GitLab and Forgejo accept any with a
  token, so the panel sends `x-access-token` (`x-token-auth` for
  bitbucket.org). GitLab deploy tokens have a name of their own.
- **A refusal is final.** "Sign in first", 401, 403 and 404 fail the deploy
  at once with one clear message instead of being retried. Hosts answer the
  same for a private and a missing repository, so the message says both.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- When a token expires, deploys fail and automatic deploys stop until a new
  one is saved. The app's Settings tab says why; there is no alert yet.
- A compromised panel can read every saved token, as it can every other
  secret. A token that can only read one repository limits what that is
  worth.
- While Git runs, the token is in that process's environment, which the
  panel's own user and root can read.
- Tokens are in `state.db` and so, sealed, in every backup (ADR-0011).
- The code of a private repository is on the server, in the built images.
- Submodules and Git LFS are still not fetched, private or not.
- The helper is unchanged and never sees a token.
