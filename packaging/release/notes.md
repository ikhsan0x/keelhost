> [!WARNING]
> Keelhost is alpha software. Use a fresh server that you can throw away.

**Update a server that runs Keelhost:** `sudo keel update`

**Install on a fresh Ubuntu 24.04 or Debian 12 server (amd64):**

```sh
v=@VERSION@
base=https://github.com/ikhsan0x/keelhost/releases/download/v$v
curl -fLO "$base/keelhost-$v-linux-amd64.tar.gz" -fLO "$base/SHA256SUMS" -fLO "$base/SHA256SUMS.sig"
curl -fLO https://raw.githubusercontent.com/ikhsan0x/keelhost/main/packaging/release/release-keys
ssh-keygen -Y verify -f release-keys -I keelhost-release -n keelhost-release -s SHA256SUMS.sig < SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf "keelhost-$v-linux-amd64.tar.gz"
sudo "keelhost-$v/packaging/installer/install.sh"
```

Go on only when `ssh-keygen` prints `Good "keelhost-release" signature` and
`sha256sum` prints `OK`.
