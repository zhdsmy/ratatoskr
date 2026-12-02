#!/bin/sh
# Fails when tracked or staged files contain private data: local paths,
# private keys, and the strings in the gitignored .private-patterns
# (router address, real ports, account names), one regex per line.
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
cd "$ROOT"

patterns="$(mktemp)"
trap 'rm -f "${patterns}"' EXIT
cat >"${patterns}" <<'PATTERNS'
/Users/[A-Za-z]
/home/[a-z][a-z0-9_-]*/
BEGIN [A-Z ]*PRIVATE KEY
PATTERNS
if [ -f .private-patterns ]; then
	grep -v -e '^#' -e '^$' .private-patterns >>"${patterns}" || true
fi

files="$(git ls-files --cached --others --exclude-standard | grep -v -e '^scripts/check-private.sh$' -e '^Cargo.lock$' -e '^web/pnpm-lock.yaml$' || true)"
[ -n "${files}" ] || exit 0

# shellcheck disable=SC2086
if printf '%s\n' ${files} | xargs grep -n -E -f "${patterns}" --; then
	printf '%s\n' "check-private: private data found; move it to AGENTS.local.md" >&2
	exit 1
fi
