# Ratatoskr

[中文](README.md)

Ratatoskr is a STUN NAT-traversal plugin for the KoolCenter / Koolshare
software center on Asuswrt-Merlin 386/388 builds (HND platform, aarch64). It
opens a public port from behind carrier-grade NAT, keeps the mapping alive,
and runs a fixed sequence of stages when the public port changes: sync →
DNAT → publish → notify.

- **Port forwarding on the router**: DNAT in the plugin's own iptables
  chains, never in the firmware's port-forward list (`vts_rulelist`). A
  firewall rebuild re-applies the chains without dropping the mapping.
- **App connections**: built-in adapters for qBittorrent, Download Station
  and Plex write the public port into the app's settings, read it back and
  reconcile it periodically. Each connection has setup steps and a read-only
  "Check connection".
- **Notifications**: Bark, Telegram, generic webhooks. A notify step in the
  flow sends the new address when every earlier step succeeded. The system
  reports failures, STUN outages and recoveries; each rule follows the
  global channels, picks its own or turns them off. A repeated failure is
  sent only once.
- **Custom steps**: HTTP callbacks, SSH commands (pinned host keys) and
  local scripts in the sync or publish stage; GitHub Gist in the publish
  stage.
- **Follow the public port**: the DNAT target port can follow the public
  port. The sync stage (for example, changing a downstream app's listen
  port) runs first; the forward switches only when all of it succeeds.
- **Run record**: the overview and the rule list show each rule's full
  public address, its forward target and the outcome of its last run, with
  the reason when it failed. A rule's run record lists every step result and
  notification receipt; older runs load on request.

The page is available in Chinese and English, in dark and light appearance,
with diagnostics (NAT type, port conflicts, firewall chain checks), logs and
an importer for Lucky STUN rules.

## Install

1. Download `ratatoskr-<version>-hnd-arm64.tar.gz` from [Releases](../../releases).
2. Software center → offline install, upload the package.
3. Open the Ratatoskr page, add rules and enable the plugin.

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

1. On the Ratatoskr page choose "Import from Lucky": enter Lucky's address
   and OpenToken, or paste an exported JSON.
2. Imported rules start disabled, because Lucky holds the same local ports.
   They use the WAN interface the plugin detects, not the interface set in
   Lucky (on PPPoE, Lucky often names `eth0` while traffic uses `ppp0`).
   Lucky callback scripts become "local script" steps in the publish stage,
   marked for review, with `${ipAddr}` replaced by `${PUBLIC_ADDR}`; they do
   not run until you confirm them.
3. Disable one rule in Lucky, enable its counterpart in Ratatoskr, then check
   the mapping, the forward and the step results.

## App connection access

An app connection gives the router write access to the app. The Apps tab
states this next to each connection. To revoke it, change the app:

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
`logs`, `import-lucky`, …). `ping` tells scripts whether the daemon runs:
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
