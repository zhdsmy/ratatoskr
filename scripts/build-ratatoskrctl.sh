#!/bin/sh
# Cross-builds the static ARM64 ratatoskrctl and checks it with
# check-binary.sh (size budget in docs/PLAN.md §3). RATATOSKR_COMMIT and
# SOURCE_DATE_EPOCH come from the environment or git; CARGO_TARGET_DIR is
# resolved by target-dir.sh.
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
cd "$ROOT"

TARGET=aarch64-unknown-linux-musl
. "${ROOT}/scripts/target-dir.sh"

if [ -z "${RATATOSKR_COMMIT:-}" ]; then
	RATATOSKR_COMMIT="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"
fi
if [ -z "${SOURCE_DATE_EPOCH:-}" ]; then
	SOURCE_DATE_EPOCH="$(git log -1 --format=%ct 2>/dev/null || echo 0)"
fi
CARGO_DIR="${CARGO_HOME:-${HOME}/.cargo}"
MAP="${TARGET_DIR}/${TARGET}/release/ratatoskrctl.map"
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=${ROOT}=/ratatoskr --remap-path-prefix=${CARGO_DIR}=/cargo -C link-arg=-Map=${MAP}"
export RATATOSKR_COMMIT SOURCE_DATE_EPOCH RUSTFLAGS

# zig compiles ring's C code; rust-lld links the musl that ships with Rust.
# Linking with zig brings zig's own libc, whose malloc never returns memory
# and rarely reuses blocks freed on other threads (0.5.0 grew past 600 MB
# on the router). `--config` overrides the linker cargo-zigbuild sets.
cargo zigbuild --release --locked --target "${TARGET}" -p ratatoskrctl \
	--config "target.${TARGET}.linker=\"rust-lld\""

if ! grep -qF 'self-contained/libc.a(malloc.lo)' "${MAP}"; then
	echo "build-ratatoskrctl: malloc does not come from Rust's musl (see ${MAP})" >&2
	exit 1
fi

sh "${ROOT}/scripts/check-binary.sh" "${RATATOSKRCTL}"
