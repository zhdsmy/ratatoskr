#!/bin/sh
# Builds the KoolCenter offline package dist/ratatoskr-<version>-hnd-arm64.tar.gz
# and checks what went into it. Layout and the deterministic tar are adapted
# from bifrost (MIT).
#
#   packaging/build.sh [--bin <ratatoskrctl>] [--web-dist <dir>] [--out <dir>]
#
# Without --bin it runs scripts/build-ratatoskrctl.sh; without --web-dist it
# runs `npm ci && npm run build` in web/. The binary must pass
# scripts/check-binary.sh, and the page assets must match their hashed
# names and stay inside the JS and CSS budgets of web/build.mjs.
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
CALLER="$(pwd)"
cd "$ROOT"

MAX_PACKAGE=3000000
MAX_JS=870000
MAX_CSS=160000

fail() {
	printf 'package: %s\n' "$*" >&2
	exit 1
}

abs() {
	case "$1" in
	/*) printf '%s\n' "$1" ;;
	*) printf '%s/%s\n' "${CALLER}" "$1" ;;
	esac
}

bin=""
web=""
out="${ROOT}/dist"
while [ $# -gt 0 ]; do
	[ $# -ge 2 ] || fail "missing value for $1"
	case "$1" in
	--bin) bin="$(abs "$2")" ;;
	--web-dist) web="$(abs "$2")" ;;
	--out) out="$(abs "$2")" ;;
	*) fail "unknown argument $1" ;;
	esac
	shift 2
done

version="$(tr -d ' \t\r\n' <plugin/ratatoskr/version)"
cargo_version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"
[ "${version}" = "${cargo_version}" ] || fail "plugin version ${version} != Cargo version ${cargo_version}"
if [ -z "${SOURCE_DATE_EPOCH:-}" ]; then
	SOURCE_DATE_EPOCH="$(git log -1 --format=%ct 2>/dev/null || echo 0)"
fi
export SOURCE_DATE_EPOCH

. "${ROOT}/scripts/target-dir.sh"
if [ -z "${bin}" ]; then
	sh scripts/build-ratatoskrctl.sh
	bin="${RATATOSKRCTL}"
fi
[ -s "${bin}" ] || fail "${bin} not found"
sh scripts/check-binary.sh "${bin}" || fail "${bin} failed its checks"

if [ -z "${web}" ]; then
	(cd web && npm ci --no-audit --no-fund --ignore-scripts && npm run build)
	web="${ROOT}/web/dist"
fi
[ -s "${web}/Module_ratatoskr.asp" ] || fail "${web}/Module_ratatoskr.asp not found"
js="$(sed -n 's@.*src="/res/\(ratatoskr-app\.[0-9a-f]\{20\}\.js\)".*@\1@p' "${web}/Module_ratatoskr.asp" | head -n 1)"
[ -n "${js}" ] || fail "Module_ratatoskr.asp names no hashed script"
css="${js%.js}.css"
if [ ! -s "${web}/res/${js}" ] || [ ! -s "${web}/res/${css}" ]; then
	fail "web assets ${js} / ${css} missing"
fi
# web/build.mjs names the pair after the sha256 of the script, then the
# styles: a stale or edited asset does not match its name.
sha256() {
	if type sha256sum >/dev/null 2>&1; then
		sha256sum | cut -d' ' -f1
	else
		shasum -a 256 | cut -d' ' -f1
	fi
}
rev="$(cat "${web}/res/${js}" "${web}/res/${css}" | sha256 | cut -c1-20)"
[ "ratatoskr-app.${rev}.js" = "${js}" ] || fail "${js} does not match its content (revision ${rev})"
js_size="$(wc -c <"${web}/res/${js}" | tr -d ' ')"
css_size="$(wc -c <"${web}/res/${css}" | tr -d ' ')"
[ "${js_size}" -le "${MAX_JS}" ] || fail "${js} is ${js_size} bytes, over ${MAX_JS}"
[ "${css_size}" -le "${MAX_CSS}" ] || fail "${css} is ${css_size} bytes, over ${MAX_CSS}"
[ -s plugin/ratatoskr/res/icon-ratatoskr.png ] || fail "plugin/ratatoskr/res/icon-ratatoskr.png missing"

stage="$(mktemp -d)"
trap 'rm -rf "${stage}"' EXIT
pkg="${stage}/ratatoskr"
mkdir -p "${pkg}/bin" "${pkg}/scripts" "${pkg}/webs" "${pkg}/res"
cp plugin/ratatoskr/.valid plugin/ratatoskr/version plugin/ratatoskr/install.sh plugin/ratatoskr/uninstall.sh "${pkg}/"
cp LICENSE NOTICE.md "${pkg}/"
sh packaging/notices.sh >"${pkg}/THIRD_PARTY_NOTICES.md"
cp "${bin}" "${pkg}/bin/ratatoskrctl"
cp plugin/ratatoskr/scripts/ratatoskr_config.sh "${pkg}/scripts/"
cp "${web}/Module_ratatoskr.asp" "${pkg}/webs/"
cp "${web}/res/${js}" "${web}/res/${css}" plugin/ratatoskr/res/icon-ratatoskr.png "${pkg}/res/"

find "${pkg}" -type d -exec chmod 755 {} +
find "${pkg}" -type f -exec chmod 644 {} +
chmod 755 "${pkg}/install.sh" "${pkg}/uninstall.sh" "${pkg}/bin/ratatoskrctl" "${pkg}/scripts/ratatoskr_config.sh"

stamp="$(TZ=UTC date -u -r "${SOURCE_DATE_EPOCH}" '+%Y%m%d%H%M.%S' 2>/dev/null ||
	TZ=UTC date -u -d "@${SOURCE_DATE_EPOCH}" '+%Y%m%d%H%M.%S')"
(
	cd "${stage}"
	LC_ALL=C find ratatoskr | LC_ALL=C sort >entries.txt
	LC_ALL=C sort -r entries.txt | while IFS= read -r p; do
		TZ=UTC touch -h -t "${stamp}" "${p}"
	done
)
tarball="${stage}/package.tar.gz"
if tar --version 2>/dev/null | grep -qi 'GNU tar'; then
	LC_ALL=C tar --format=ustar --sort=name --mtime="@${SOURCE_DATE_EPOCH}" \
		--owner=0 --group=0 --numeric-owner -cf - -C "${stage}" ratatoskr | gzip -9 -n >"${tarball}"
else
	COPYFILE_DISABLE=1 LC_ALL=C tar --format=ustar --no-xattrs --uid 0 --gid 0 --uname "" --gname "" \
		--no-recursion -C "${stage}" -T "${stage}/entries.txt" -cf - | gzip -9 -n >"${tarball}"
fi

# --- check what the tarball holds ------------------------------------------
check="${stage}/check"
mkdir -p "${check}"
tar -tzf "${tarball}" | sed 's@/$@@' >"${check}/list"
while IFS= read -r entry; do
	case "${entry}" in
	ratatoskr | ratatoskr/*) ;;
	*) fail "unexpected entry ${entry}" ;;
	esac
	case "${entry}" in
	*.DS_Store | */._* | *..*) fail "forbidden entry ${entry}" ;;
	esac
done <"${check}/list"
for req in .valid version install.sh uninstall.sh LICENSE NOTICE.md THIRD_PARTY_NOTICES.md bin/ratatoskrctl \
	scripts/ratatoskr_config.sh webs/Module_ratatoskr.asp res/icon-ratatoskr.png "res/${js}" "res/${css}"; do
	grep -Fqx "ratatoskr/${req}" "${check}/list" || fail "missing ratatoskr/${req}"
done
tar -xzf "${tarball}" -C "${check}"
grep -Fq '__RATATOSKR_ASSETS__' "${check}/ratatoskr/webs/Module_ratatoskr.asp" && fail "ASP still has the asset placeholder"
if [ ! -x "${check}/ratatoskr/install.sh" ] || [ ! -x "${check}/ratatoskr/bin/ratatoskrctl" ]; then
	fail "lost the executable bit"
fi
if grep -rlF -e "${ROOT}" -e "${HOME}/" "${check}/ratatoskr" >/dev/null 2>&1; then
	fail "package contains a local path"
fi
size="$(wc -c <"${tarball}" | tr -d ' ')"
[ "${size}" -le "${MAX_PACKAGE}" ] || fail "package ${size} bytes exceeds ${MAX_PACKAGE}"

mkdir -p "${out}"
name="ratatoskr-${version}-hnd-arm64.tar.gz"
mv -f "${tarball}" "${out}/${name}"
sum="$(sha256sum "${out}/${name}" 2>/dev/null || shasum -a 256 "${out}/${name}")"
printf '%s\n%s bytes\nsha256 %s\n' "${out}/${name}" "${size}" "${sum%% *}"
