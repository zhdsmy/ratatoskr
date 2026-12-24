# Ratatoskr

[中文](README.md)

Reach devices at home from the internet, without a public IP.

Ratatoskr is a NAT-traversal plugin for the KoolCenter / Koolshare software
center on Asuswrt-Merlin 386/388 builds (HND platform, aarch64). It uses STUN
to get a public address (an IP and a port) from behind carrier-grade NAT, and
forwards what arrives there to the device you choose. The public port changes
now and then. The plugin then does what has to follow: it sets the app's
port, switches the forward, updates other services and sends you the new
address.

Not every network can do this; symmetric NAT cannot, for example. The network
check on the Diagnostics tab tells you.

## What it does

- **The overview starts with the answer**: one line says whether everything
  is fine. If not, each problem comes with its reason and what to do next.
  Below it, every rule shows its public address (with a copy button), the
  device it forwards to and its last sync.
- **Adding a rule**: a wizard asks what you want to reach from the internet:
  qBittorrent, Download Station, Plex, or another device or service. Pick the
  device from the ones the router knows, or type its IP. The full rule editor
  is there when you need more control.
- **Forwarding**: to a fixed port on the device, or to the same port as the
  public one. The plugin uses its own iptables chains and never changes the
  router's own port forwarding list (`vts_rulelist`). When the router
  rebuilds its firewall, the forwards come back and the public address stays.
- **Apps**: qBittorrent, Download Station and Plex are built in. The plugin
  writes the new public port into the app's settings, reads it back and then
  checks it from time to time. Each connection has setup steps and a
  read-only "Check connection".
- **Notifications**: Bark, Telegram and webhooks. After a sync the plugin
  sends you the new address. Problem alerts report a failed sync, an
  interruption and its end; the same failure is reported once. Each rule uses
  the default settings, picks its own channels or sends none.
- **Custom steps**: HTTP requests, SSH commands (with a pinned host key) and
  router scripts, run before or after the forward switches. When a step
  before the switch fails, the old forward stays. A GitHub Gist can be
  updated after the switch.
- **Sync history**: a rule's details show what each step of a sync did, how
  it ended and whether the notifications arrived, with the reason when
  something failed.
- **Diagnostics**: the network check says whether your network allows this,
  for TCP and UDP separately. The environment check finds port conflicts, a
  firewall that does not allow forwarding and the like. The log is here too.

The page is available in Chinese and English, in dark and light appearance,
and can import STUN rules from Lucky.

## Install

1. Download `ratatoskr-<version>-hnd-arm64.tar.gz` from [Releases](../../releases).
2. Software center → offline install, upload the package.
3. Open the Ratatoskr page. On first use it guides you through checking the
   network, adding a rule and enabling the plugin.
4. Once the rule says "Ready", try it from your phone on mobile data.

To upgrade, install the new package the same way. Upgrades keep
`/koolshare/configs/ratatoskr/` (rules, channels, secrets) and the current
port forwards; when the new version fails to start, the old one is restored.
Uninstalling keeps the configuration directory for a later reinstall; delete
it by hand when you no longer need it. Uninstalling or deleting an app
connection does not take back the access an app gave the router; revoke it
as described in "App connection access".

### Verify the download

```sh
openssl dgst -sha256 -verify release-1.pub.pem -signature SHA256SUMS.sig SHA256SUMS
sha256sum -c --ignore-missing SHA256SUMS
```

The public key is in `packaging/keys/`.

## Moving from Lucky

1. On the Overview tab choose "Add rule", then "Import from Lucky". Enter
   Lucky's address and OpenToken, or paste an exported JSON.
2. Imported rules start disabled, because Lucky holds the same router ports.
   They use the WAN interface the plugin detects, not the interface set in
   Lucky (on PPPoE, Lucky often names `eth0` while traffic uses `ppp0`).
   With "Also import callback scripts" ticked, Lucky callback scripts become
   "Router script" steps that run after the switch, marked "Needs review",
   with `${ipAddr}` replaced by `${PUBLIC_ADDR}`; they do not run until you
   confirm them.
3. Disable one rule in Lucky, enable its counterpart in Ratatoskr, then check
   the public address, the forward and the last sync.

## App connection access

An app connection gives the router write access to the app. Each connection
on the Apps tab states this under "Access". To revoke it, change the app:

| App | Access the router has | How to revoke |
|---|---|---|
| qBittorrent | Full WebUI control, including "Run external program on completion" (commands on the qBittorrent host) | API key: delete or regenerate the API key under "Web UI → Authentication". User name and password: change the WebUI password. Whitelist: remove the router IP from "Bypass authentication for clients in whitelisted IP subnets" |
| Plex | Server owner level; when linked through plex.tv, also access to plex.tv as your Plex account | Linked: remove Ratatoskr under "Settings → Authorized Devices" in Plex. Allowed network: remove the router IP from "Settings → Network → List of IP addresses and networks that are allowed without auth". Token: remove the token's device under "Authorized Devices" |
| Download Station | Full NAS administrator (dedicated account) | Disable or delete the dedicated account in DSM "Control Panel → User & Group" |

With the whitelist methods, LAN devices that reach qBittorrent or Plex
through the public address are NATed to the router IP and get the same
access.

## Command line

The plugin installs `/koolshare/bin/ratatoskrctl`; `ratatoskrctl help` lists
every command (`status`, `ping`, `probe`, `resync`, `doctor`, `nat-check`,
`logs`, `import-lucky`, …). `ping` tells scripts whether the service runs:
exit 0 running, 3 not running, 4 starting or stopping, 1 cannot tell.
Messages on the router are in Chinese.

## Development

Design: [docs/PLAN.md](docs/PLAN.md) (Chinese). Page interface:
[docs/dev/ui-rpc.md](docs/dev/ui-rpc.md).

```sh
./scripts/install-build-tools.sh       # pinned zig, cargo-zigbuild, cargo-deny
./scripts/verify-local.sh              # Rust, page, package, BusyBox 1.25 install test
./packaging/build.sh                   # dist/ratatoskr-<version>-hnd-arm64.tar.gz
```

## License

[MIT](LICENSE). Adapted code and third-party components: [NOTICE.md](NOTICE.md).
Ratatoskr is not affiliated with Lucky or the Koolshare project.
