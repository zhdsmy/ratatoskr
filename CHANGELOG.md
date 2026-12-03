# Changelog

All notable changes are listed here. Versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.4.1] - 2026-12-04

### Added

- The rule list replays a rule's last run step by step: once by itself when
  a new event arrives while the flow is open, or on request. The replay is
  headed with the event's time and kind, shows its progress, scales the
  recorded times with at least half a second per step, and can be stopped.
- The flow diagram moves. While a session waits, particles run from STUN to
  the public address; while the daemon runs the flow or the editor tests a
  step, they run through every stage. During a STUN outage the particle
  waits at the public address in the warning color. A disabled rule stays
  still.
- A motion switch on the flow diagram, kept in the browser. The diagram also
  stays still when the system asks for reduced motion, and pauses while the
  page is hidden.

### Fixed

- On a narrow page the rule list squeezed the enable switch and clipped the
  rule details. The buttons now wrap below them.

## [0.4.0] - 2026-12-04

### Added

- Each rule runs a flow of four fixed stages: sync, DNAT, publish and notify.
  Actions are now steps, and each step belongs to a stage. qBittorrent and
  Download Station steps sync; Plex and Gist steps publish; a custom step
  (HTTP, SSH or script) chooses sync or publish. Every step is optional.
- Notify steps send only when everything before them succeeded, the DNAT
  switch included. A notify step uses the default channels and the success
  template unless it sets its own.
- Each rule chooses where its system notifications go (link failure and
  recovery, STUN down and up): the default channels, channels of its own, or
  none. This replaces the rule's notification switch.
- A flow diagram shows the stages of a rule with the results of the last
  run: in the rule editor, where a step node opens the step, and read-only
  in the rule list. The overview shows the last event's steps as dots.
- `test_step` replaces `test_action`. A notify step's test message is headed
  as a test.

### Changed

- The config is `schema` 2. A schema 1 config is converted once, when the
  daemon starts or, while it is stopped, before the first write from the
  page. The original is kept as `config.v1.json`. Conversions that change
  behavior are logged.
- The global "mapping update" notification is gone. A notify step takes its
  place, and the `update` template is now `success`.
- The system now reports a link recovery only after it reported the failure.
  The recovery goes only to the alert channels that the event's notify steps
  did not already reach; the event notice says so. A STUN recovery folds into
  the notify steps of the address change in the same way.
- A retry that succeeds is headed "联动已恢复" only after a failure
  notification; otherwise it keeps the headline of the event it retries.
- A notify step sends within the flow, with its own retries per channel. Its
  failure is shown on the step but does not fail the event or retry it.
- Event records list step results with their stage, and the DNAT switch as
  a step. They no longer have `actions` and `dnat`; events saved by earlier
  versions still show their results.
- `port_sync_required` is gone: the stage replaces the port-sync switch. New
  issue codes `invalid_stage` and `no_default_channel`.
- The page script budget is 850 KB (was 800 KB).

### Removed

- Notify actions that sent only on failure. The rule's system notifications
  cover failures.

## [0.3.3] - 2026-12-04

### Added

- The rule editor and the general settings say which saved rules a save
  restarts the STUN session of, before saving. After the save, the page
  reports for each restarted rule whether its public address changed, and so
  whether its actions run and a notification goes out.
- `save` returns the sessions it started (`restarted`), and the status shows
  each rule's session number (`session`).

### Changed

- A new WAN interface setting applies when the config is saved, not at the
  next 30-second check.

## [0.3.2] - 2026-12-03

### Fixed

- A mapping saved just before the daemon stopped or crashed, with its
  actions not yet run, now runs them on the next start. Before, the page
  showed the new mapping while apps, DNAT and the Gist kept the old one
  until a manual resync or the next change. An event cut short by a stop
  is no longer recorded, so it also runs again.
- Each DNAT forward now matches only its own rule's interface. With rules
  on different WAN interfaces, every forward used to apply on all of them.
  The chain is rewritten once after the upgrade.
- Concurrent writes of the status file no longer share one temporary file,
  which could publish a torn or older snapshot. Write errors are logged.
- App reconciliation checks only the connections that are due. A rule with
  several connections used to check all of them on the shortest interval,
  including connections with checks turned off.
- A STUN server listed twice, or two names for the same address, counts as
  one vote when servers must agree on a mapping.
- Page calls stop at their deadline even when the router never answers a
  result read; the page used to wait forever.

## [0.3.1] - 2026-12-03

### Added

- Gist actions have a secret field. The content refers to it as
  `{{secret}}`, e.g. a proxy password in a published policy line. It is
  stored like the token: only in the 0600 configuration, never shown on
  the page. Saving content that uses `{{secret}}` without one is an error.

### Fixed

- Gist actions read replies up to 1 MiB instead of 64 KiB. GitHub returns
  every file of the gist and its revision history, so a gist with many
  files or revisions failed with "gist 响应不是 JSON".

## [0.3.0] - 2026-12-03

### Added

- qBittorrent connections can use an API key (qBittorrent 5.2 or later),
  sent as a bearer token without a login. It is the default for new
  connections; user name and password and the IP whitelist remain.
- Plex connections can be linked to the owner's Plex account: the page
  shows a code to enter at plex.tv/link, and the router keeps only a
  device key. It gets the server token from plex.tv when needed, keeps
  tokens in memory, and fetches a new one once when Plex rejects it.
  Removing Ratatoskr from Plex's Authorized Devices revokes it. Linking is
  the default for new Plex connections; the allowed network and a token
  entered by hand remain.
- Async page calls can report progress before their result.

### Changed

- The connection editor has a sign-in selector for qBittorrent and Plex;
  saving one method clears the stored secrets of the others. The access
  note and the revoke steps follow the selected method.

## [0.2.0] - 2026-12-03

### Added

- App connections on a new Apps tab. Built-in adapters for qBittorrent,
  Plex and Download Station set the app's port to the public port: read,
  write only when it differs, read back. qBittorrent and Download Station
  listen on the public port (`follow` rules, port sync before the DNAT
  switch); Plex keeps its listener and publishes the port (`fixed` rules).
  Each connection has numbered setup steps, a read-only "Check connection"
  whose results are codes the page translates, and states what access it
  gives the router, who else gets it and how to revoke it. A rule can be
  created from a connection.
- An `app` action that uses a connection. One connection serves one enabled
  rule. A failure that cannot be fixed by retrying (authentication, a
  read-back that differs, a setting that is off in the app) is final at
  once; authentication failures also pause the connection until a check
  passes or the connection is edited.
- Reconciliation: the daemon compares each connection's port with the
  public port (qBittorrent and Plex every 10 minutes, Download Station
  every 30 by default) and runs a `drift` event when they differ. Listening
  apps are first checked with a TCP connection to the target.
- Download Station over HTTPS verifies the certificate for a configured
  name or against a pinned public-key fingerprint shown by the check. DSM
  login uses POST and the session ID never reaches logs or results.
- Global notifications on a new Notifications tab, which also holds the
  channels: mapping updated, actions failed, STUN down (after 5 minutes by
  default) and STUN recovered, with built-in templates that can be edited.
  Rules inherit them, can opt out, and have a note that goes into the
  message. A failure is sent once until it changes; an unreachable app is
  reported only when the automatic retry fails too. Messages go out from a
  separate queue with its own retries.
- "Send test" for each channel.
- Template variables `{{headline}}`, `{{note}}`, `{{down_for}}`,
  `{{error}}`, `{{result}}` and `{{ok}}` for notifications. In
  notification text a line whose variables are all empty is dropped.
- Webhook bodies escape variables as JSON strings; an empty body sends the
  event as JSON.
- Bark `copy` (the public address by default) and `icon`.

### Changed

- A failed `notify` action no longer marks the event failed or causes a
  retry.
- Tabs are Overview, Rules, Apps, Notifications, Settings, Diagnostics.

### Security

- App passwords and tokens are secrets: they stay in the 0600 config file
  and are never sent to the page, logs or job files.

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

[Unreleased]: https://github.com/zhdsmy/ratatoskr/compare/v0.4.1...HEAD
[0.4.1]: https://github.com/zhdsmy/ratatoskr/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/zhdsmy/ratatoskr/compare/v0.3.3...v0.4.0
[0.3.3]: https://github.com/zhdsmy/ratatoskr/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/zhdsmy/ratatoskr/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/zhdsmy/ratatoskr/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/zhdsmy/ratatoskr/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.5...v0.2.0
[0.1.5]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/zhdsmy/ratatoskr/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/zhdsmy/ratatoskr/releases/tag/v0.1.0
