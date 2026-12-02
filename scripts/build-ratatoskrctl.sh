#!/bin/sh
# Cross-builds the static ARM64 ratatoskrctl and checks the size budget
# (docs/PLAN.md §3). RATATOSKR_COMMIT and SOURCE_DATE_EPOCH come from the
# environment or git.
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
cd "$ROOT"

TARGET=aarch64-unknown-linux-musl
BIN="${CARGO_TARGET_DIR:-target}/${TARGET}/release/ratatoskrctl"
MAX_RAW=4000000
MAX_GZIP=2000000

fail() {
	printf 'build-ratatoskrctl: %s\n' "$*" >&2
	exit 1
}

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

raw="$(wc -c <"${BIN}" | tr -d ' ')"
packed="$(gzip -9 -c "${BIN}" | wc -c | tr -d ' ')"
info="$(file -b "${BIN}")"
printf '%s\n%s bytes, gzip -9 %s bytes\n%s\n' "${BIN}" "${raw}" "${packed}" "${info}"

case "${info}" in
*"ARM aarch64"*) ;;
*) fail "not an ARM aarch64 executable" ;;
esac
case "${info}" in
*"statically linked"* | *"static-pie linked"*) ;;
*) fail "not statically linked" ;;
esac
[ "${raw}" -le "${MAX_RAW}" ] || fail "size ${raw} exceeds ${MAX_RAW} bytes"
[ "${packed}" -le "${MAX_GZIP}" ] || fail "gzip -9 size ${packed} exceeds ${MAX_GZIP} bytes"
if grep -qF -e "${ROOT}" -e "${CARGO_DIR}" -e "${HOME}/" "${BIN}"; then
	fail "binary contains a local path"
fi
