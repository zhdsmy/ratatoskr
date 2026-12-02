# Notices

Ratatoskr is a STUN NAT-traversal plugin for the KoolCenter / Koolshare
software center. It is released under the MIT License (see `LICENSE`).
Ratatoskr is not affiliated with Lucky or the Koolshare project and contains
no code, pages, icons or text from them.

The third-party libraries compiled into `ratatoskrctl` and bundled into the
page are listed with their licenses in `THIRD_PARTY_NOTICES.md`, which
`packaging/notices.sh` generates for every package.

## Adapted code (MIT, same author)

- **bifrost** (KoolCenter Tailscale plugin), which in turn adapts po0fw
  `asus-merlin/` (commit `0d9532d`):
  - `plugin/ratatoskr/install.sh` and `uninstall.sh`: atomic page asset
    publishing, hashed asset cleanup, dbus registration
  - `plugin/ratatoskr/webs/Module_ratatoskr.asp`: the firmware page shell
  - `packaging/build.sh`: package layout and the deterministic tarball
  - `web/`: build script, Shadow DOM mount, preview server and test fixtures
- **HEIMDALL** (KoolCenter proxy plugin):
  - `plugin/ratatoskr/scripts/ratatoskr_config.sh`: the page RPC bridge
  - `web/` transport: `/_api/`, `/_upload` and `/_temp/` calls
  - CI and the pinned build-tool installer under `scripts/` and `.github/`
