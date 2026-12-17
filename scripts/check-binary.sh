#!/bin/sh
# Checks a release ratatoskrctl: a static ARM aarch64 executable inside the
# size budget (docs/PLAN.md §3), built from this version, without local
# paths. Used by build-ratatoskrctl.sh and packaging/build.sh.
#
#   scripts/check-binary.sh <ratatoskrctl>
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
MAX_RAW=4000000
MAX_GZIP=2000000

fail() {
	printf 'check-binary: %s\n' "$*" >&2
	exit 1
}

BIN="${1:-}"
if [ -z "${BIN}" ] || [ ! -s "${BIN}" ]; then
	fail "${BIN:-<ratatoskrctl>} not found"
fi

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

# The version tag in ratatoskrctl's main.rs, so a binary that cannot run
# here still says what it is.
version="$(tr -d ' \t\r\n' <"${ROOT}/plugin/ratatoskr/version")"
if ! LC_ALL=C grep -aqF "ratatoskr-version=${version};" "${BIN}"; then
	fail "binary is not version ${version} (plugin/ratatoskr/version)"
fi

CARGO_DIR="${CARGO_HOME:-${HOME}/.cargo}"
if LC_ALL=C grep -aqF -e "${ROOT}" -e "${CARGO_DIR}" -e "${HOME}/" "${BIN}"; then
	fail "binary contains a local path"
fi
