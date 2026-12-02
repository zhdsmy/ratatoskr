#!/bin/sh
# Everything CI runs, in one go.
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
cd "$ROOT"

log() {
	printf '\n==> %s\n' "$*"
}

if [ "${RATATOSKR_SKIP_RUST:-0}" != "1" ]; then
	log "rust"
	./scripts/verify-rust.sh
fi

if [ "${RATATOSKR_SKIP_UI:-0}" != "1" ] && [ -f web/package.json ]; then
	log "ui"
	(cd web && npm ci --no-audit --no-fund --ignore-scripts && npm run check && npm test)
fi

if [ "${RATATOSKR_SKIP_PACKAGE:-0}" != "1" ] && [ -f web/package.json ]; then
	log "package and BusyBox install test"
	./packaging/build.sh --bin target/aarch64-unknown-linux-musl/release/ratatoskrctl --web-dist web/dist --out dist
	./tests/install/run.sh
fi

log "shell scripts"
./scripts/check-sh.sh

if type actionlint >/dev/null 2>&1 && [ -d .github/workflows ]; then
	log "actionlint"
	actionlint
fi

log "private data"
./scripts/check-private.sh

log "local verification passed"
