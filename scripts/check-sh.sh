#!/bin/sh
# Router scripts run under BusyBox ash 1.25: syntax check (BusyBox when
# available) and shellcheck in POSIX sh mode.
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
cd "$ROOT"

files="$(find scripts plugin packaging tests -name '*.sh' -type f 2>/dev/null | sort)"
[ -n "${files}" ] || exit 0

shell="sh"
if command -v busybox >/dev/null 2>&1; then
	shell="busybox sh"
fi
for f in ${files}; do
	${shell} -n "${f}"
done

# Constructs that BusyBox 1.25 rejects or that the plugin rules forbid.
# shellcheck disable=SC2016
hits="$(find plugin packaging -name '*.sh' -type f -exec grep -n -e 'command -v' -e '\[\[' -e 'eval \$(dbus export' {} + 2>/dev/null || true)"
if [ -n "${hits}" ]; then
	printf '%s\n%s\n' "${hits}" "check-sh: forbidden construct in router scripts" >&2
	exit 1
fi

if command -v shellcheck >/dev/null 2>&1; then
	# shellcheck disable=SC2086
	shellcheck -s sh ${files}
else
	printf '%s\n' "check-sh: shellcheck not installed, skipped" >&2
fi
