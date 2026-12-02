#!/bin/sh
# Rust checks: format, lints, tests, licenses and the ARM64 build.
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
cd "$ROOT"

log() {
	printf '\n==> %s\n' "$*"
}

log "cargo fmt"
cargo fmt --all --check

log "cargo clippy"
cargo clippy --workspace --all-targets --locked -- -D warnings

log "cargo test"
cargo test --workspace --locked

log "cargo deny"
cargo deny --locked check

log "ratatoskrctl ARM64 build"
./scripts/build-ratatoskrctl.sh
