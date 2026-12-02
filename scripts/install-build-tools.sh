#!/bin/sh
# Installs the build tools pinned in packaging/build-tools.lock.json into
# <dir> and prints one directory per line for PATH. CI only (x86_64 Linux);
# macOS uses Homebrew.
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
LOCK="${ROOT}/packaging/build-tools.lock.json"
DEST="${1:?usage: install-build-tools.sh <dir>}"

mkdir -p "${DEST}"
for tool in zig cargo-zigbuild cargo-deny; do
	url="$(jq -r --arg t "${tool}" '.build_tools[$t].url // ""' "${LOCK}")"
	sha="$(jq -r --arg t "${tool}" '.build_tools[$t].sha256 // ""' "${LOCK}")"
	if [ -z "${url}" ] || [ -z "${sha}" ]; then
		printf '%s\n' "build-tools.lock.json has no entry for ${tool}" >&2
		exit 1
	fi
	archive="${DEST}/${url##*/}"
	curl -fsSL --retry 3 -o "${archive}" "${url}"
	printf '%s  %s\n' "${sha}" "${archive}" | sha256sum -c - >&2
	mkdir -p "${DEST}/${tool}"
	tar -xf "${archive}" -C "${DEST}/${tool}" --strip-components=1
	rm -f "${archive}"
	printf '%s\n' "${DEST}/${tool}"
done
