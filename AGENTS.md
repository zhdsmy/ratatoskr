# Agent Guide

Ratatoskr is a STUN NAT-traversal plugin for the KoolCenter/Koolshare 386/388
software center (Asuswrt-Merlin, HND, arm64). It replaces Lucky's STUN module
and owns the follow-up actions (DNAT, notifications, app port sync). Read
`docs/PLAN.md` before changing the design.

## Hard Rules

- Use `ratatoskr` as the module name and dbus prefix (no underscores). Do not
  reuse Lucky's module name, dbus keys, or file paths.
- Rust: workspace `crates/*`, edition 2024, target
  `aarch64-unknown-linux-musl`, built by `scripts/build-ratatoskrctl.sh`
  (`cargo zigbuild --release --locked`, linked by `rust-lld` against Rust's
  musl). Never link with zig: its libc malloc does not return memory. Keep
  `unsafe_code = "deny"`, deny clippy `unwrap`/`expect`, and keep the release
  binary inside the size budget in `docs/PLAN.md`.
- Router scripts run under BusyBox `/bin/sh` 1.25: no bashisms, use `type`
  instead of `command -v`, `umask 022` in every entry script, never
  `eval $(dbus export ...)`. Check with `busybox sh -n` and `shellcheck -s sh`.
- Never write the firmware's `vts_rulelist`/NVRAM. DNAT lives in the plugin's
  own `RATATOSKR_*` chains; `start_nat` re-applies rules without restarting the
  daemon.
- Upgrades must preserve `/koolshare/configs/ratatoskr/`. Secrets stay in the
  0600 config file only: never in dbus, logs, job files, or UI responses.
- Do not copy scripts, pages, icons, or text from Lucky, koolshare/rogsoft, or
  other repositories without a compatible license.
- Never commit router addresses, public IPs, ports of a real deployment,
  credentials, or local absolute paths. Keep private notes in
  `AGENTS.local.md` (gitignored). If it is missing, ask the user.
- Before changing a router, back up the files you replace and state the
  rollback. Stop plugins through their own scripts, not by killing processes.
- Docs and plans are Chinese; `AGENTS.md` and `CHANGELOG.md` are English.
  Router-facing messages are Chinese; the UI defaults to zh-CN with English.
- The UI follows the `softcenter-design` skill (Kumo in Shadow DOM) and
  matches bifrost's look. Read that skill before building or reviewing pages.
