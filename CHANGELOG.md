# Changelog

All notable changes are listed here. Versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.6.1] - 2026-12-25

### Fixed

- A probe round always has time to ask the next server when one does not
  answer: at least one probe timeout for each answer it needs and one more
  (9 s with the defaults). Since 0.5.0 a round ended at the next keepalive
  with one probe timeout as its minimum. A rule whose keepalive interval was
  no longer than its probe timeout therefore had one timeout for the whole
  round, and every time one of the first servers in the list did not
  answer, the log read "探测失败" and, a few seconds later, "STUN 已恢复".
  Rules with longer intervals were hit when a round began shortly before a
  keepalive. A keepalive can now be up to two probe timeouts later than
  before.

### Changed

- A round that runs out of time names the servers that did not answer.

## [0.6.0] - 2026-12-25

### Added

- Pick the device a rule forwards to by name, from the devices the router
  knows. Typing an IP still works. The new read-only call `lan_hosts` merges
  the ARP table, DHCP leases and reservations, prefers the names set in the
  router, and returns no MAC addresses.
- "Add rule" opens a wizard that asks what you want to reach from the
  internet: qBittorrent, Download Station, Plex, or another device or
  service. Importing from Lucky and a blank rule are there too.
- While there are no rules, the overview guides you through checking the
  network, adding the first rule and enabling the plugin.
- The network test ends with a conclusion: whether your network allows
  this, for TCP and UDP separately. It says nothing about reaching a device
  from the internet; try that from a phone on mobile data.
- The overview says in one line whether everything is fine. If not, it lists
  what needs attention and what to do about it, with a button to the page or
  rule where you can.

### Changed

- The page no longer expects you to know NAT, STUN or DNAT. No setting is
  gone; those that rarely change are folded under "Advanced". The config
  format and what the daemon does are the same.
- Five tabs instead of six: the rules are on the overview. A rule's details
  hold its sync history (was "Run record"), "Refresh address" (was "Probe
  again") and "Sync again" (was "Resync"). "Delete rule" is at the bottom of
  the rule editor.
- Rule editor: the common settings come first, and forwarding is a choice of
  three sentences. Steps are grouped as "Before the switch" and "After the
  switch". New rules start enabled and forward to a fixed port; a rule made
  from an app connection forwards the way that app needs. Rules imported
  from Lucky still start disabled.
- Notifications tab: one card for how messages are sent, one for when. The
  first channel you add becomes the default one, because without a default
  no problem alert goes out. A channel's ID and rarely used fields are
  folded, and so is the wording of the notifications.
- Settings tab: every item says what it is for. The form that trusts an SSH
  host appears once there is a key to log in with.
- Apps tab: a connection names the rule that uses it, and a connection's ID,
  check interval and certificate fields are folded.
- Diagnostics tab: the network test comes first. The environment check
  starts with how many items need attention, lists those first and folds the
  rest.
- The page, the notifications and the messages use the same plain words, for
  example "public address" (was mapping), "router port" (local port), "the
  service" (daemon), "sync" (flow) and "problem alerts" (system
  notifications). Log lines and config fields keep the technical terms.
- The default titles and bodies of the notifications are reworded. They
  apply where a template is blank; templates you wrote yourself stay as they
  are. If something on the receiving side matches the old default text,
  update it. A notification still waiting during the upgrade goes out once
  with its old words.
- The default failure notification has a line for `{{error}}`. The
  notification about an app that cannot log in uses this template and now
  says why.
- Messages from the daemon, the installer and the uninstaller say what
  happened and what to do next, and the plugin's entry in the software
  center says in one sentence what it is for.
- The page script budget is 870 KB (was 850 KB).

### Fixed

- The answer of a single STUN server was in English on the Chinese page and
  in interruption notifications.
- The last problem alert on the Notifications tab gave its reason twice,
  showed the channel's ID instead of its name, and read "Failed" when one of
  two channels had received it.
- The sync history named notification channels by their ID. It shows their
  names.
- A step without a name left a gap in a notification's list of results
  ("✓" with nothing after it). The line names the step by its type, as the
  page does. Steps made on the page have no name unless you give them one.
- Trusting the key of a NAS while its connection was open for editing did not
  last: the next save dropped the key.
- The question to save an app connection before linking Plex could turn into
  the one about checking the connection.

## [0.5.2] - 2026-12-19

### Fixed

- A failed `nvram` (for example while the router is out of memory) no
  longer reads as "no WAN interface". The daemon keeps the WAN interface it
  has and logs the error once. `doctor` shows the `nvram` error in its WAN
  and firmware port forward checks, and `nat-check` and `fw-apply` without
  the daemon stop with it.
- In the rule editor, a custom step's type and stage sit side by side only
  where the stage name fits; narrower pages stack them. A select no longer
  grows past its column: a value too long ends with an ellipsis.

### Changed

- The daemon logs its WAN interface at start.
- A command that converts a schema 1 config writes the conversion lines to
  the service log and its other lines to stderr. Before, every later line
  of that command also went to the service log.

## [0.5.1] - 2026-12-19

### Upgrade notes

- 0.5.0 was not published. Upgrading from 0.4.1 brings every 0.5.0 change
  below, and its upgrade notes apply.

### Fixed

- The daemon's memory no longer grows without bound. Release builds up to
  0.5.0 were linked with zig's own libc, whose `malloc` never returns memory
  to the system and rarely reuses blocks freed on another thread. On a
  router, 0.5.0 held about 650 MB (resident plus swap) after two days. The
  router then could not start `iptables` or `nvram`, so DNAT steps failed
  with "Out of memory" and "WAN interface not found". The binary is now
  linked by `rust-lld` against the musl that ships with Rust (mallocng);
  zig only compiles ring's C code. The build fails when the link map shows
  `malloc` from anywhere else.

## [0.5.0] - 2026-12-17

Not published; these changes were first released in 0.5.1.

### Upgrade notes

- System notifications are now sent, retried and confirmed per channel, and a
  recovery is eligible only for targets that accepted the failure or `down`. One
  outage can therefore send more messages than 0.4.1 did.
- Saves, step tests and channel tests must carry the config version the page
  loaded or the user confirmed. A page left open from 0.4.1 can do none of
  them: reload it after the upgrade.
- A restart can repeat a send whose receipt was still in memory. Expired,
  ineligible and changed targets are skipped. Missing or unreadable
  generation records invalidate outstanding target-specific work.

### Added

- Run records replace the flow diagram. The rule list opens a rule's latest
  run in place; older runs load on request and are refetched when the rule's
  history changes (`history_rev`). "View record" on the overview opens it and
  moves the focus to its heading.
- One verdict for the header, the overview health items and each rule: the
  full address with a copy button, "Last mapping" when no mapping is current,
  the TCP target check with its time, quorum warnings and outage length.
  A failed run links to the place that fixes it: connections, diagnostics or
  notifications.
- Step results carry a reason code and parameters: a DNAT step says
  `verified` or `switched` with its target, or `shadowed` or
  `persist_failed`; a notify step says `sent`, `partial` or `failed` with the
  channels. The page translates them and shows the raw message only when
  there is no code. Deliveries carry per-channel codes (`send_failed`,
  `spawn_failed`, `gone`, `retargeted`, `expired`, `stale`, `outbox_full`).
- Status: `persist.quarantine_failed` and `persist.held`, a rule's
  `conflict` (`self` while an old session still holds the port, or
  `external`), and for connections the source of the port reading (`api` or
  `tcp`) and the router's own TCP check.
- Lucky import has an "Also import callback scripts" option, off by default,
  with a warning; the reply lists the scripts left behind. No script text
  comes with `load`, reviewed or not: `load` lists each script's path, size
  and review state (`scripts`). The editor shows that and reads the text
  with the new `inspect_step` only on request, with stored secrets it knows
  masked longest first, including short values. This read-only reference
  cannot replace the draft. A blank script keeps the stored text unless
  explicitly cleared.
- SSH trust takes two steps: read the host key, confirm its fingerprint,
  then trust it and log in once. A private key can be imported from a file.
- `ratatoskrctl ping` (exit code 5: running but busy), `test-step` through
  the daemon, `prune-rpc`, `config-snapshot`, `config-restore` and
  `import-lucky --include-scripts`.

### Changed

- Config versions are opaque tokens kept in `config.rev`; every write gets a
  new one, even with the same content. A save without the loaded
  `base_version` is refused (`version_required`); a save over a newer file is
  a conflict (`config_conflict`).
- A blank secret keeps its stored value only while it is bound to the same
  place: the origin (`scheme://host[:port]`) of its server or URL, plus the
  account for passwords and the gist and file for Gist secrets. Another path
  on the same origin keeps it; another origin, account, gist or file asks for
  it again at that field (`secret_reenter`).
- Secret header rows keep their value by name only when the page lists them
  in `keep`. A row deleted and made again is `fresh` and starts empty, a row
  renamed from a stored row (`renamed`) needs a new value or an explicit clear, and a blank row the page says nothing
  about is refused (`secret_ambiguous`). `tests/vectors/secret-binding.json`
  checks the backend and the preview against the same cases.
- Server lists name each endpoint once (`duplicate_server`): host case, a
  final dot and the default port do not make a new entry. The default port
  is 3478 for STUN servers and 80, the port keepalive connects to, for
  keepalive hosts.
- Step and channel tests run only the config version the user confirmed
  (`config_version`). After another save they do not run: the page says so,
  reloads and asks again. `config_stale` (the daemon has the file but has not
  loaded it yet) is retried up to three times without a new confirmation.
- A custom Webhook whose body lacks `{{is_test}}` is warned about before its
  test is sent, from the channel list and from a notify step that reaches
  it, including after saving. Cancel sends nothing. Whitespace-only bodies
  use the default JSON with the test marker.
- Step tests run inside the daemon, on the rule's own worker, once, and only
  with a current mapping, notify steps too. The page waits up to 16 minutes
  and translates every refusal (`config_stale`, `no_step`, `needs_review`,
  `disabled`, `not_running`, `busy`, `no_mapping`, `timeout`).
- Runs carry an identity (session, mapping generation, effective revision)
  checked before every external write, the DNAT switch and the commit; work
  of another identity is dropped, never merged.
- Each failure receipt belongs to its incident, delivery ID, channel and
  target generation. A failed resync cannot erase a previous acceptance.
  Unsettled incidents survive a new failure or a ninth outage. The system
  outbox admits up to 64 messages and 64 KiB of payload, with a 24-hour
  expiry. A restart can resume unfinished deliveries.
- `config.rev` assigns opaque generations in a random namespace. Rebuilding
  it invalidates prior identities. Recreating a deleted owner requires no
  saved tombstone. The sender checks the rule, incident and original target
  again at dequeue, during waits and before retries. A changed target is
  recorded as `retargeted`.
- Fixed DNAT repairs check the original steps, apps and recipients before
  completing a run. Changing a script, a secret or a Webhook path cancels
  the old repair. Reload and ordinary app authentication results share a
  commit boundary, so an old response cannot pause a new account.
- Webhook tests carry `X-Ratatoskr-Test: 1`, and `{{is_test}}` is `true` in
  test messages.
- DNAT: every WAN interface's path is checked (shadowing rules, foreign rules
  in our chain, duplicate or conditional jumps); confirmed ports are bound to
  the target and the sync steps, at start too; an offline `fw-apply` makes
  the same checks as a start. A `fixed` rule that cannot be read back fails
  its run and sends no success notice.
- A `follow` switch checks the path after writing and before it confirms the
  new port. Signing requires the same generation, a conflict-free rule,
  the expected interface and the exact forward in both plan and table.
  A rule above our jump that catches the traffic without further
  conditions fails the DNAT step (`shadowed`): the forward is taken out
  again, any old confirmation is revoked, and `fw.message` starts with
  `转发被拦截：`. A rule that may match (for example with `-s`) only adds to
  `fw.warnings`.
- Every completed run saves the event, completion generation, pause and
  repair state and any notices together, including when no notice is due.
  A failed terminal save is retried from memory.
- A notify step's event and outbox record are saved before its first
  message goes out. When that save fails nothing is sent, the step is
  `persist_failed`, and the mapping runs again once the state can be saved.
  Interrupted steps keep unfinished channels and the remaining retry
  budget. A step stays pending until all channels settle. A broken
  `state.json` that cannot be copied aside is never overwritten.
- The rule editor is ordered by task: basics and forwarding, the steps after
  an address change, notifications, advanced network settings. A step that
  writes elsewhere runs only after "Run once" is confirmed; with unsaved
  changes it becomes "Save and run", which needs a saved, reloaded and
  re-read config and then waits for the new mapping.
- The page treats `config_version` as opaque. A save keeps the version its
  editor started from: when another save of the page changed the config
  first, it is refused and the draft stays. Only the newest config load is
  applied, and a failed one marks the page stale.
- Status snapshots are ordered by the daemon start the `status` call
  confirmed and its sequence number, never by wall-clock time. While the
  status is lost, the daemon is stopped or its start is unconfirmed, rules
  show their last mapping, and "Resync", "Run once" and "Re-apply" are
  unavailable.
- Default notification channels: narrowing them lists the rules that lose a
  receiver and asks first; removing the last one while steps inherit it is
  blocked, and so is deleting a channel that a step, custom alerts or the
  last default still uses. Without default channels a notify step must name
  one.
- The overview keeps the DNAT mode apart from what the router reads back:
  "No forwarding needed" only for mode `none`, "Unverified" when there is no
  confirmed reading, and "Not active" with the reason when the forward failed
  or is shadowed.
- A write or test whose reply does not arrive says the outcome is
  unconfirmed and asks to check before retrying. The step timeout covers one
  attempt; retries, backoff and waiting for the clock come on top.
- A refused save opens the section, step or tab that holds the error and
  focuses its first invalid field, or the error summary.
- Scripts: start, stop, restart, the watchdog, `start_nat`, enable, disable,
  install and uninstall share one lifecycle lock. Install, takeover and
  rollback stop the daemon through its stop script and wait while it is
  starting, stopping or busy; one that refuses the check is not killed and
  the backup is kept, and one that stopped answering is killed only after
  8 seconds and a check of its process identity.
- Install: the config is snapshotted under the config lock and restored on
  rollback only when unchanged or changed only by this upgrade's conversion;
  otherwise it stays and the snapshot is kept as
  `config.json.pre-upgrade.*`. A rollback that cannot bring the old daemon
  back keeps its backup, and uninstall refuses until it is resolved. dbus
  values, empty ones too, are backed up exactly; uninstall checks every
  removal and can run again.

### Removed

- The flow diagram, its motion and replay, and the motion switch. The page
  no longer touches browser storage, `ratatoskr.motion` included.

### Fixed

- HTTP requests follow only same-origin redirects, at most three, so
  credentials never reach another origin.
- Script and SSH steps report a fixed summary (exit code, timeout, signal);
  their output stays in the local log and never reaches the status, events
  or notifications.
- The request sweep checks exact names, file type and age and removes up
  to 512 stale regular files per directory per pass. Unrelated entries,
  directories and links do not consume that budget. A failed five-minute
  cleanup registration is reported after installation. Disabled start and
  maintenance retry it without starting the daemon. An unreadable watchdog
  status is `null` and the operation reports failure.
- A takeover keeps the original migration token and recovery backup until
  restoration succeeds. Uninstall refuses while recovery is outstanding.
  Uninstall stops before general removal if stop or DNAT cleanup fails.
  Later failures report leftovers and keep the configuration. Removed items
  stay removed. The control binary, bridge and uninstaller go last in that
  order, stopping at the first error.
- STUN answers with port 0 or an unspecified address do not vote. UDP
  keepalive waits for a real reply. TCP keepalive shares one round deadline
  across DNS, connection and HTTP. At most four outstanding resolver
  threads can run. Spawn failure or saturation returns a retryable error.
  A late lookup can hold a slot until it finishes.
- Rules whose port is taken by another program or by the firmware's port
  forwarding wait in `conflict` instead of taking it.
- Download Station: framing and length are checked, every resolved address
  is tried, and work after the deadline is not sent. qBittorrent settings
  that cannot be read show as unverified. Plex server tokens are cached per
  server and expire.
- Bark and Telegram need a 2xx status as well as their success field.
- Check and test results stay with the saved version they ran on: a renamed
  connection or channel shows its result after "Save and check" or "Save and
  test", and an edited one hides the old result.
- The Diagnostics NAT form puts the port-0 hint under the port field.
- A run with mixed notification results keeps its badge and lists every
  non-zero count (failed, queued, waiting for review, delivered); notify
  steps and system notices count individual channels, including partial
  deliveries. A recovery merged into a step is counted once.
- Confirmation popovers sit above toasts, so a toast never covers the button
  that confirms the next step.
- The web build keeps the weights each Phosphor icon is drawn with, aliased
  imports included. The TypeScript parser checks spread props and nested
  expressions and rejects unsupported dynamic weights.
- English run records no longer show Chinese delivery text, and a DNAT
  result no longer repeats its target.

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

[Unreleased]: https://github.com/zhdsmy/ratatoskr/compare/v0.6.1...HEAD
[0.6.1]: https://github.com/zhdsmy/ratatoskr/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/zhdsmy/ratatoskr/compare/v0.5.2...v0.6.0
[0.5.2]: https://github.com/zhdsmy/ratatoskr/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/zhdsmy/ratatoskr/compare/v0.4.1...v0.5.1
[0.5.0]: https://github.com/zhdsmy/ratatoskr/commit/6b1763e375f99d556c690d69b4fe1ab3ef5f61db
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
