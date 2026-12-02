#!/bin/sh
# Install, upgrade, rollback and uninstall test with BusyBox 1.25, the
# router's version. Docker Hub has 1.25 only for amd64, so the shell runs
# emulated on ARM hosts and the aarch64 ratatoskrctl runs natively; x86
# hosts need qemu binfmt for the binary (CI: docker/setup-qemu-action).
#
#   tests/install/run.sh [package.tar.gz]   default: the newest in dist/
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)"
# busybox:1.25 (a single-platform manifest)
IMAGE='busybox@sha256:29f5d56d12684887bdfa50dcd29fc31eea4aaf4ad3bec43daf19026a7ce69912'

pkg="${1:-}"
if [ -z "${pkg}" ]; then
	for f in "${ROOT}"/dist/ratatoskr-*-hnd-arm64.tar.gz; do
		[ -f "${f}" ] && { [ -z "${pkg}" ] || [ "${f}" -nt "${pkg}" ]; } && pkg="${f}"
	done
fi
if [ -z "${pkg}" ] || [ ! -f "${pkg}" ]; then
	echo "install test: no package; run packaging/build.sh first" >&2
	exit 1
fi
if ! type docker >/dev/null 2>&1 || ! docker version >/dev/null 2>&1; then
	echo "install test: Docker is required" >&2
	exit 1
fi

stage="$(mktemp -d)"
container=""
cleanup() {
	[ -z "${container}" ] || docker rm -f "${container}" >/dev/null 2>&1 || true
	rm -rf "${stage}"
}
trap cleanup EXIT
mkdir "${stage}/check"
cp "${ROOT}/tests/install/container.sh" "${stage}/check/"
cp "${pkg}" "${stage}/check/package.tar.gz"
container="$(docker create "${IMAGE}" sh /check/container.sh /check/package.tar.gz)"
docker cp "${stage}/check" "${container}:/check"
docker start -a "${container}"
