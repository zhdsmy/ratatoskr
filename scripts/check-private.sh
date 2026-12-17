#!/bin/sh
# Fails when tracked or staged files contain private data: local paths,
# private keys, and the strings in the gitignored .private-patterns
# (router address, real ports, account names), one regex per line.
# Reports only `<file>:<line> (pattern #<n>)`, never the matching text, and
# fails on a grep error as well as on a match.
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
cd "$ROOT"

fail() {
	printf 'check-private: %s\n' "$*" >&2
	exit 1
}

work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT
patterns="${work}/patterns"
cat >"${patterns}" <<'PATTERNS'
/Users/[A-Za-z]
/home/[a-z][a-z0-9_-]*/
BEGIN [A-Z ]*PRIVATE KEY
PATTERNS
if [ -f .private-patterns ]; then
	# grep exits 1 when every line is a comment: that is fine.
	rc=0
	grep -v -e '^#' -e '^$' .private-patterns >>"${patterns}" || rc=$?
	[ "${rc}" -le 1 ] || fail "cannot read .private-patterns"
fi

git ls-files -z --cached --others --exclude-standard >"${work}/files.z" || fail "git ls-files failed"
# One path per line for the shell; a path with a newline cannot be told
# apart, so it is an error.
tr '\0' '\n' <"${work}/files.z" >"${work}/files"
nul="$(tr -cd '\0' <"${work}/files.z" | wc -c | tr -d ' ')"
lines="$(wc -l <"${work}/files" | tr -d ' ')"
[ "${nul}" = "${lines}" ] || fail "a tracked path contains a newline"

found=0
errors=0
while IFS= read -r f; do
	case "${f}" in
	scripts/check-private.sh | Cargo.lock | web/pnpm-lock.yaml) continue ;;
	esac
	[ -f "${f}" ] || continue
	rc=0
	grep -q -a -E -f "${patterns}" -- "${f}" 2>/dev/null || rc=$?
	case "${rc}" in
	0) ;;
	1) continue ;;
	*)
		printf 'check-private: cannot read %s\n' "${f}" >&2
		errors=1
		continue
		;;
	esac
	n=0
	while IFS= read -r p; do
		n=$((n + 1))
		rc=0
		grep -n -a -E -e "${p}" -- "${f}" >"${work}/hits" 2>/dev/null || rc=$?
		case "${rc}" in
		0)
			found=1
			cut -d: -f1 "${work}/hits" | while IFS= read -r line; do
				printf '%s:%s (pattern #%s)\n' "${f}" "${line}" "${n}"
			done
			;;
		1) ;;
		*)
			printf 'check-private: grep failed on %s (pattern #%s)\n' "${f}" "${n}" >&2
			errors=1
			;;
		esac
	done <"${patterns}"
done <"${work}/files"

if [ "${found}" = 1 ]; then
	fail "private data found; move it to AGENTS.local.md"
fi
[ "${errors}" = 0 ] || fail "some files could not be checked"
