#!/bin/sh
# Ratatoskr installer and upgrader for the KoolCenter software center. The
# software center unpacks the package to /tmp/ratatoskr and runs this file.
# Asset publishing and dbus registration are adapted from bifrost (MIT).
#
# An upgrade keeps /koolshare/configs/ratatoskr/ and the DNAT chains. When
# a step fails after files changed, the old files come back and the old
# daemon starts again.

# The software center runs scripts with umask 0.
umask 022

DIR=$(cd "$(dirname "$0")" && pwd)
KSROOT="${RATATOSKR_KSROOT:-/koolshare}"
RUN_DIR="${RATATOSKR_RUN:-/tmp/ratatoskr-run}"
export RATATOSKR_KSROOT="${KSROOT}" RATATOSKR_RUN="${RUN_DIR}"

if [ ! -f "${KSROOT}/scripts/base.sh" ]; then
	echo "未检测到 Koolshare 软件中心环境（缺少 base.sh），退出安装"
	exit 1
fi
# base.sh defines echo_date as an alias. ash expands aliases while parsing,
# so the fallback must come first; the alias then wins.
echo_date() { echo "$@"; }
# shellcheck source=/dev/null
. "${KSROOT}/scripts/base.sh"

BIN="${KSROOT}/bin"
SCRIPTS="${KSROOT}/scripts"
INITD="${KSROOT}/init.d"
WEBS="${KSROOT}/webs"
RES="${KSROOT}/res"
HOME_DIR="${KSROOT}/ratatoskr"
ASSET_RE='^ratatoskr-app\.[0-9a-f]{20}\.(js|css)$'

fail() {
	echo_date "$*"
	exit 1
}

# --- checks before anything changes -----------------------------------------

type dbus >/dev/null 2>&1 || fail "未检测到 Koolshare 软件中心环境（缺少 dbus），退出安装"
ARCH=$(uname -m 2>/dev/null)
[ "${ARCH}" = aarch64 ] || fail "不支持的系统架构：${ARCH:-unknown}（只支持 aarch64），退出安装"
for tool in iptables cru; do
	type "${tool}" >/dev/null 2>&1 || fail "缺少必需命令 ${tool}，退出安装"
done
[ "$(tr -d ' \t\r\n' <"${DIR}/.valid" 2>/dev/null)" = hnd ] || fail "安装包不适用于本固件（.valid），退出安装"
VERSION=$(tr -d ' \t\r\n' <"${DIR}/version" 2>/dev/null)
[ -n "${VERSION}" ] || fail "安装包缺少版本号，退出安装"
for f in bin/ratatoskrctl scripts/ratatoskr_config.sh uninstall.sh webs/Module_ratatoskr.asp res/icon-ratatoskr.png; do
	[ -s "${DIR}/${f}" ] || fail "安装包缺少 ${f}，退出安装"
done
chmod 755 "${DIR}/bin/ratatoskrctl"
"${DIR}/bin/ratatoskrctl" version >/dev/null 2>&1 || fail "安装包里的程序无法在本机运行，退出安装"
JS=$(sed -n 's@.*src="/res/\(ratatoskr-app\.[0-9a-f]\{20\}\.js\)".*@\1@p' "${DIR}/webs/Module_ratatoskr.asp" | head -n 1)
[ -n "${JS}" ] || fail "页面缺少资源文件名，退出安装"
CSS="${JS%.js}.css"
for f in "${JS}" "${CSS}"; do
	[ -s "${DIR}/res/${f}" ] || fail "安装包缺少页面资源 ${f}，退出安装"
done

# --- lock and backup ----------------------------------------------------------

if ! mkdir -p "${RUN_DIR}" || ! chmod 700 "${RUN_DIR}"; then
	fail "创建运行目录失败，退出安装"
fi
LOCK="${RUN_DIR}/install.lock"
mkdir "${LOCK}" 2>/dev/null || fail "另一个安装或卸载正在进行（${LOCK}），退出安装"
STAGE="${RUN_DIR}/install.$$"
DIRTY=0
STARTED_NEW=0
WAS_RUNNING=0

PATHS="${BIN}/ratatoskrctl ${BIN}/ratatoskrd ${SCRIPTS}/ratatoskr_config.sh ${SCRIPTS}/uninstall_ratatoskr.sh
${INITD}/S99ratatoskr.sh ${INITD}/N99ratatoskr.sh ${WEBS}/Module_ratatoskr.asp ${RES}/icon-ratatoskr.png
${RES}/${JS} ${RES}/${CSS} ${HOME_DIR}"
for f in "${RES}"/ratatoskr-app.*; do
	printf '%s\n' "${f##*/}" | grep -Eq "${ASSET_RE}" && PATHS="${PATHS} ${f}"
done
DBUS_KEYS="ratatoskr_enable softcenter_module_ratatoskr_install softcenter_module_ratatoskr_name
softcenter_module_ratatoskr_title softcenter_module_ratatoskr_description softcenter_module_ratatoskr_version"

# Copies every path that exists into the stage; a path without a copy did
# not exist before.
backup() {
	mkdir "${STAGE}" || return 1
	_n=0
	for p in ${PATHS}; do
		_n=$((_n + 1))
		printf '%s %s\n' "${_n}" "${p}" >>"${STAGE}/paths" || return 1
		if [ -e "${p}" ] || [ -L "${p}" ]; then
			cp -a "${p}" "${STAGE}/save.${_n}" || return 1
		fi
	done
	for k in ${DBUS_KEYS}; do
		_v=$(dbus get "${k}" 2>/dev/null)
		[ -n "${_v}" ] && printf '%s=%s\n' "${k}" "${_v}" >>"${STAGE}/dbus"
	done
	return 0
}

# shellcheck disable=SC2329
rollback() {
	while read -r _n p; do
		rm -rf "${p}"
		if [ -e "${STAGE}/save.${_n}" ] || [ -L "${STAGE}/save.${_n}" ]; then
			cp -a "${STAGE}/save.${_n}" "${p}" || return 1
		fi
	done <"${STAGE}/paths"
	for k in ${DBUS_KEYS}; do
		if _row=$(grep "^${k}=" "${STAGE}/dbus" 2>/dev/null); then
			dbus set "${_row}" >/dev/null 2>&1
		else
			dbus remove "${k}" >/dev/null 2>&1
		fi
	done
	return 0
}

# shellcheck disable=SC2317,SC2329
on_exit() {
	_rc=$?
	trap '' INT TERM
	if [ "${_rc}" -ne 0 ] && [ "${DIRTY}" = 1 ]; then
		if [ "${STARTED_NEW}" = 1 ]; then
			"${BIN}/ratatoskrctl" stop >/dev/null 2>&1
		fi
		if rollback; then
			echo_date "已恢复安装前的文件"
			if [ "${WAS_RUNNING}" = 1 ] && ! sh "${SCRIPTS}/ratatoskr_config.sh" start; then
				echo_date "原 Ratatoskr 服务没有启动，请到插件页面查看"
			fi
		else
			echo_date "恢复旧文件失败，备份保留在 ${STAGE}"
			STAGE=""
		fi
	fi
	[ -n "${STAGE}" ] && rm -rf "${STAGE}"
	rmdir "${LOCK}" 2>/dev/null
	exit "${_rc}"
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

backup || fail "备份现有文件失败，退出安装"

UPGRADE=0
[ "$(dbus get softcenter_module_ratatoskr_install 2>/dev/null)" = 1 ] && UPGRADE=1
[ -x "${BIN}/ratatoskrctl" ] && UPGRADE=1

# --- stop the old daemon (DNAT stays) -----------------------------------------

if [ "${UPGRADE}" = 1 ] && [ -x "${BIN}/ratatoskrctl" ]; then
	if "${BIN}/ratatoskrctl" status --json 2>/dev/null | grep -q '"pid"'; then
		WAS_RUNNING=1
		echo_date "正在停止运行中的 Ratatoskr..."
		"${BIN}/ratatoskrctl" stop >/dev/null 2>&1 || fail "停止 Ratatoskr 失败，已中止升级"
	fi
fi

# --- files --------------------------------------------------------------------

# Copies $1 to $2 through a temporary name in the same directory.
publish() {
	_tmp="${2%/*}/.ratatoskr.new.$$"
	if cp -f "$1" "${_tmp}" && chmod "$3" "${_tmp}" && mv -f "${_tmp}" "$2"; then
		return 0
	fi
	rm -f "${_tmp}"
	return 1
}

install_files() {
	mkdir -p "${BIN}" "${SCRIPTS}" "${INITD}" "${WEBS}" "${RES}" "${HOME_DIR}" || return 1
	publish "${DIR}/bin/ratatoskrctl" "${BIN}/ratatoskrctl" 755 || return 1
	ln -sf ratatoskrctl "${BIN}/ratatoskrd" || return 1
	publish "${DIR}/scripts/ratatoskr_config.sh" "${SCRIPTS}/ratatoskr_config.sh" 755 || return 1
	publish "${DIR}/uninstall.sh" "${SCRIPTS}/uninstall_ratatoskr.sh" 755 || return 1
	ln -sf "${SCRIPTS}/ratatoskr_config.sh" "${INITD}/S99ratatoskr.sh" || return 1
	ln -sf "${SCRIPTS}/ratatoskr_config.sh" "${INITD}/N99ratatoskr.sh" || return 1
	publish "${DIR}/version" "${HOME_DIR}/version" 644 || return 1
	for f in LICENSE NOTICE.md; do
		[ ! -f "${DIR}/${f}" ] || publish "${DIR}/${f}" "${HOME_DIR}/${f}" 644 || return 1
	done
	publish "${DIR}/res/icon-ratatoskr.png" "${RES}/icon-ratatoskr.png" 644 || return 1
	# The assets first, then the page that names them.
	publish "${DIR}/res/${JS}" "${RES}/${JS}" 644 || return 1
	publish "${DIR}/res/${CSS}" "${RES}/${CSS}" 644 || return 1
	publish "${DIR}/webs/Module_ratatoskr.asp" "${WEBS}/Module_ratatoskr.asp" 644 || return 1
	for f in "${RES}"/ratatoskr-app.*; do
		_b=${f##*/}
		case "${_b}" in
		"${JS}" | "${CSS}") continue ;;
		esac
		if printf '%s\n' "${_b}" | grep -Eq "${ASSET_RE}"; then
			rm -f "${f}" || return 1
		fi
	done
	"${BIN}/ratatoskrctl" version >/dev/null 2>&1
}

DIRTY=1
install_files || fail "复制插件文件失败，退出安装"

# --- software center registration --------------------------------------------

[ -n "$(dbus get ratatoskr_enable 2>/dev/null)" ] || dbus set ratatoskr_enable=0 >/dev/null 2>&1 || fail "写入 dbus 失败"
for row in softcenter_module_ratatoskr_install=1 softcenter_module_ratatoskr_name=ratatoskr \
	softcenter_module_ratatoskr_title=Ratatoskr "softcenter_module_ratatoskr_version=${VERSION}" \
	"softcenter_module_ratatoskr_description=STUN 内网穿透：维护公网映射和端口转发，通知并同步下游应用"; do
	dbus set "${row}" >/dev/null 2>&1 || fail "写入 dbus 失败"
done

# --- start --------------------------------------------------------------------

if [ "$(dbus get ratatoskr_enable 2>/dev/null)" = 1 ]; then
	echo_date "正在启动 Ratatoskr..."
	STARTED_NEW=1
	if ! sh "${SCRIPTS}/ratatoskr_config.sh" start; then
		[ "${WAS_RUNNING}" = 1 ] && fail "新版本没有启动，正在恢复旧版本"
		echo_date "Ratatoskr 没有启动，请到插件页面查看"
	fi
fi

DIRTY=0
if [ "${UPGRADE}" = 1 ]; then
	echo_date "Ratatoskr ${VERSION} 升级完成"
elif [ -f "${KSROOT}/configs/ratatoskr/config.json" ]; then
	echo_date "Ratatoskr ${VERSION} 安装完成，已读取保留的配置，请到插件页面启用"
else
	echo_date "Ratatoskr ${VERSION} 安装完成，请到插件页面添加规则后启用"
fi
exit 0
