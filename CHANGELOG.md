# Changelog

All notable changes are listed here. Versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.5] - 2026-12-03

### Changed

- The software center list shows the icon as a 214 px tile with a 57 px
  corner, centred in the 240 px image, the same size and corner as most
  other plugins (DNS查询 among them). The page header keeps the full tile,
  drawn from the SVG in the page bundle instead of `/res/icon-ratatoskr.png`.

## [0.1.4] - 2026-12-02

### Changed

- New icon, in one series with Bifrost and HEIMDALL: a white squirrel with
  signal arcs on a copper tile.
- The page subtitle is shorter, so the language, theme and back controls
  stay on the title row.

## [0.1.3] - 2026-12-02

### Fixed

- A DNAT target that did not answer right after the switch stayed marked
  unreachable until the next mapping change, which is common for `follow`
  rules: the app starts listening on the synced port a few seconds later.
  The 30-second self-check now probes failed targets again.
- `ssh-trust` left `known_hosts` with the mode dbclient gave it, which
  follows the caller's umask (0666 from a router shell). It is now 0600.

## [0.1.2] - 2026-12-02

### Fixed

- `ssh-trust` created the SSH home directory with the shell's umask (0777
  in a router shell). Directories the plugin creates, parents included, now
  get the intended mode (0700).

## [0.1.1] - 2026-12-02

### Fixed

- Lucky import: imported rules follow the detected WAN interface instead of
  Lucky's interface setting, which names the physical port on PPPoE and
  made the DNAT jump miss inbound traffic.
- Lucky import: `${ipAddr}` and `#{ipAddr}` in callback scripts become
  `${PUBLIC_ADDR}`.

## [0.1.0] - 2026-12-02

### Added

- STUN mappings over TCP and UDP from a fixed local port, with keepalive,
  change detection, multi-server validation and retry backoff.
- Router DNAT in the plugin's own `RATATOSKR_*` iptables chains: fixed or
  follow-the-public-port targets, re-applied by `start_nat` without restarting
  the daemon, self-check every 30 seconds, TCP target reachability check.
- Action pipeline on mapping changes: port-sync actions, then the DNAT
  switch, then the rest; stop on failure, retries with backoff, per-event
  history, waiting for NTP before HTTPS.
- Actions: Bark, Telegram and webhook notifications; HTTP; GitHub Gist with
  read-back; SSH through dbclient with pinned host keys; local scripts.
- `{{var}}` templates with per-context variable sets; secrets kept only in
  the 0600 configuration file and scrubbed from messages.
- `ratatoskrctl`: `status`, `probe`, `resync`, `fw-apply`, `doctor`,
  `nat-check`, `test-action`, `ssh-keygen`, `ssh-trust`, `import-lucky`,
  `logs`.
- Lucky import from the OpenToken API or an exported JSON; imported rules
  start disabled and scripts wait for review.
- Software center plugin: Kumo page (zh-CN and English, dark and light),
  install and upgrade that keep the configuration and roll back on failure,
  uninstall, watchdog.

[Unreleased]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.5...HEAD
[0.1.5]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/zhdsmy/ratatoskr/releases/tag/v0.1.0
