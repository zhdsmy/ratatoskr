#!/bin/sh
# Sourced by the build scripts after they set ROOT: TARGET_DIR is Cargo's
# target directory, CARGO_TARGET_DIR when set (absolute as it is, relative
# to ROOT, where the scripts run cargo), else ROOT/target.

case "${CARGO_TARGET_DIR:-}" in
'') TARGET_DIR="${ROOT}/target" ;;
/*) TARGET_DIR="${CARGO_TARGET_DIR}" ;;
*) TARGET_DIR="${ROOT}/${CARGO_TARGET_DIR}" ;;
esac
# shellcheck disable=SC2034
RATATOSKRCTL="${TARGET_DIR}/aarch64-unknown-linux-musl/release/ratatoskrctl"
