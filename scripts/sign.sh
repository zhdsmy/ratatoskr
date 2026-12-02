#!/bin/sh
# Signs files with an ECDSA P-256 private key: writes <file>.sig next to
# each (DER signature over SHA-256, verifiable with `openssl dgst -sha256
# -verify`). Adapted from bifrost (MIT).
#
#   scripts/sign.sh <private-key.pem> <file> [file...]
set -eu

[ $# -ge 2 ] || {
	echo "usage: $0 <private-key.pem> <file> [file...]" >&2
	exit 1
}
key="$1"
shift
[ -r "${key}" ] || {
	echo "sign: private key not readable" >&2
	exit 1
}
for f in "$@"; do
	tmp="${f}.sig.tmp.$$"
	if ! openssl dgst -sha256 -sign "${key}" -out "${tmp}" "${f}"; then
		rm -f "${tmp}"
		exit 1
	fi
	chmod 644 "${tmp}"
	mv -f "${tmp}" "${f}.sig"
done
