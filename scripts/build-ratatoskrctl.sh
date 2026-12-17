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
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=${ROOT}=/ratatoskr --remap-path-prefix=${CARGO_DIR}=/cargo"
export RATATOSKR_COMMIT SOURCE_DATE_EPOCH RUSTFLAGS

cargo zigbuild --release --locked --target "${TARGET}" -p ratatoskrctl

sh "${ROOT}/scripts/check-binary.sh" "${RATATOSKRCTL}"
