#!/bin/sh
# Ratatoskr installer and upgrader for the KoolCenter software center. The
# software center unpacks the package to /tmp/ratatoskr and runs this file.
# Asset publishing and dbus registration are adapted from bifrost (MIT).
#
# An upgrade keeps /koolshare/configs/ratatoskr/ and the DNAT chains. It
# holds the install lock (writers of the config refuse while it is held)
# and the lifecycle lock (no start, stop, watchdog or start_nat runs in
# between). When a step fails after files changed, the old daemon is
# confirmed gone, the files and dbus keys come back, the config comes back
# when it is still the snapshot's or exactly this upgrade's conversion
# (any other write stays, with the snapshot kept next to it), and a daemon
# that ran before must answer again. The backup and the lock stay when any
# of that fails, for the next install to finish.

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
CONFIG_DIR="${KSROOT}/configs/ratatoskr"
ASSET_RE='^ratatoskr-app\.[0-9a-f]{20}\.(js|css)$'

fail() {
	echo_date "$*"
	exit 1
}

# --- checks before anything changes -----------------------------------------

type dbus >/dev/null 2>&1 || fail "未检测到 Koolshare 软件中心环境（缺少 dbus），退出安装"
ARCH=$(uname -m 2>/dev/null)
[ "${ARCH}" = aarch64 ] || fail "不支持的系统架构：${ARCH:-unknown}（只支持 aarch64），退出安装"
for tool in iptables iptables-restore cru; do
	type "${tool}" >/dev/null 2>&1 || fail "缺少必需命令 ${tool}，退出安装"
done
type conntrack >/dev/null 2>&1 ||
	echo_date "提示：没有 conntrack 命令，DNAT 目标变化后旧连接要等超时才会断开"
[ "$(tr -d ' \t\r\n' <"${DIR}/.valid" 2>/dev/null)" = hnd ] || fail "安装包不适用于本固件（.valid），退出安装"
VERSION=$(tr -d ' \t\r\n' <"${DIR}/version" 2>/dev/null)
[ -n "${VERSION}" ] || fail "安装包缺少版本号，退出安装"
for f in bin/ratatoskrctl scripts/ratatoskr_config.sh uninstall.sh webs/Module_ratatoskr.asp res/icon-ratatoskr.png; do
	[ -s "${DIR}/${f}" ] || fail "安装包缺少 ${f}，退出安装"
done
chmod 755 "${DIR}/bin/ratatoskrctl"
case "$("${DIR}/bin/ratatoskrctl" version 2>/dev/null)" in
"ratatoskrctl ${VERSION} "* | "ratatoskrctl ${VERSION}") ;;
'') fail "安装包里的程序无法在本机运行，退出安装" ;;
*) fail "安装包里的程序版本与 version 文件（${VERSION}）不一致，退出安装" ;;
esac
JS=$(sed -n 's@.*src="/res/\(ratatoskr-app\.[0-9a-f]\{20\}\.js\)".*@\1@p' "${DIR}/webs/Module_ratatoskr.asp" | head -n 1)
[ -n "${JS}" ] || fail "页面缺少资源文件名，退出安装"
CSS="${JS%.js}.css"
for f in "${JS}" "${CSS}"; do
	[ -s "${DIR}/res/${f}" ] || fail "安装包缺少页面资源 ${f}，退出安装"
done

# The daemon and lock helpers of the new version.
# shellcheck disable=SC2034
RATATOSKR_NO_MAIN=1
# shellcheck source=/dev/null
. "${DIR}/scripts/ratatoskr_config.sh" || fail "安装包里的脚本无法加载，退出安装"
unset RATATOSKR_NO_MAIN

# --- lock ---------------------------------------------------------------------

lock_take install || fail "另一个安装或卸载正在进行（${LOCK}），退出安装"
OWN_STAGE=''
STAGE="${LOCK_BACKUP}"
DIRTY=0
STOPPED_OLD=0
WAS_RUNNING=0
LOCK_HELD=1
TAKING_OVER=0
[ -z "${LOCK_BACKUP}" ] || TAKING_OVER=1
# The token of the install whose conversion a rollback may undo.
MIGRATED_BY="${LOCK_MIGRATED_BY:-${RATATOSKR_LOCK_TOKEN}}"

PATHS="${BIN}/ratatoskrctl ${BIN}/ratatoskrd ${SCRIPTS}/ratatoskr_config.sh ${SCRIPTS}/uninstall_ratatoskr.sh
${INITD}/S99ratatoskr.sh ${INITD}/N99ratatoskr.sh ${WEBS}/Module_ratatoskr.asp ${RES}/icon-ratatoskr.png
${RES}/${JS} ${RES}/${CSS} ${HOME_DIR}"
for f in "${RES}"/ratatoskr-app.*; do
	printf '%s\n' "${f##*/}" | grep -Eq "${ASSET_RE}" && PATHS="${PATHS} ${f}"
done
DBUS_KEYS="ratatoskr_enable softcenter_module_ratatoskr_install softcenter_module_ratatoskr_name
softcenter_module_ratatoskr_title softcenter_module_ratatoskr_description softcenter_module_ratatoskr_version"

set_stage() {
	lock_write install "$1" && return 0
	echo_date "无法在 ${LOCK}/owner 记录安装阶段 $1"
	return 1
}

# --- backup ---------------------------------------------------------------------

# Copies every path that exists into the stage (a path without a copy did
# not exist before), each dbus key that exists into its own file (an empty
# value too), and the config with its version record under the config lock
# (ratatoskrctl config-snapshot). `complete` marks a backup that a
# rollback can trust.
backup() {
	mkdir "${STAGE}" || return 1
	OWN_STAGE="${STAGE}"
	chmod 700 "${STAGE}" || return 1
	_n=0
	for p in ${PATHS}; do
		_n=$((_n + 1))
		printf '%s %s\n' "${_n}" "${p}" >>"${STAGE}/paths" || return 1
		if [ -e "${p}" ] || [ -L "${p}" ]; then
			cp -a "${p}" "${STAGE}/save.${_n}" || return 1
		fi
	done
	for k in ${DBUS_KEYS}; do
		_v=$(dbus_read "${k}")
		case $? in
		0)
			printf '%s' "${_v}" >"${STAGE}/dbus.${k}" || return 1
			[ "$(cat "${STAGE}/dbus.${k}")" = "${_v}" ] || return 1
			;;
		1) ;;
		*) return 1 ;;
		esac
	done
	"${DIR}/bin/ratatoskrctl" config-snapshot "${STAGE}/config" || return 1
	printf 'was_running=%s\n' "${WAS_RUNNING}" >"${STAGE}/meta" || return 1
	: >"${STAGE}/complete"
}

# --- rollback -------------------------------------------------------------------

# The config as it was, when it is still the snapshot's or exactly the
# conversion of the install with token MIGRATED_BY (the same bytes, mode
# 0600, its version record, and no schema 1 copy of that conversion). A
# config someone else wrote after the snapshot stays; the snapshot is kept
# next to it and the rollback goes on.
restore_config() {
	_cr_out=$("${DIR}/bin/ratatoskrctl" config-restore "${STAGE}/config" --migrated-by "${MIGRATED_BY}" 2>&1)
	_cr=$?
	[ -z "${_cr_out}" ] || echo_date "${_cr_out}"
	[ "${_cr}" = 0 ] || [ "${_cr}" = 2 ]
}

restore_files() {
	_rf=0
	while read -r _n p; do
		rm -rf "${p}"
		if [ -e "${STAGE}/save.${_n}" ] || [ -L "${STAGE}/save.${_n}" ]; then
			cp -a "${STAGE}/save.${_n}" "${p}" || _rf=1
		elif [ -e "${p}" ] || [ -L "${p}" ]; then
			_rf=1
		fi
	done <"${STAGE}/paths"
	return "${_rf}"
}

# Each key as it was: a saved value (an empty one too) is written and read
# back; a key that did not exist is removed and must be gone.
restore_dbus() {
	_rd=0
	for k in ${DBUS_KEYS}; do
		if [ -f "${STAGE}/dbus.${k}" ]; then
			_v=$(cat "${STAGE}/dbus.${k}")
			dbus_put "${k}" "${_v}" || _rd=1
			continue
		fi
		dbus_read "${k}" >/dev/null
		case $? in
		1) ;;
		0)
			dbus remove "${k}" >/dev/null 2>&1 || _rd=1
			dbus_read "${k}" >/dev/null
			[ $? -eq 1 ] || _rd=1
			;;
		*) _rd=1 ;;
		esac
	done
	return "${_rd}"
}

# The daemon of the restored version answers within 10 seconds.
old_daemon_ok() {
	_od=0
	while :; do
		daemon_state
		case $? in
		0 | 5) return 0 ;;
		esac
		[ "${_od}" -lt 10 ] || return 1
		sleep 1
		_od=$((_od + 1))
	done
}

# Confirms that no daemon runs: asks it to stop and waits, with the rules
# of daemon_settle (a daemon that answers or refuses the check is never
# ended). Without ratatoskrctl nothing can answer: a daemon confirmed as
# ours is ended.
daemon_gone() {
	if [ -x "${CTL}" ]; then
		daemon_stop
		return
	fi
	daemon_kill || return 1
	daemon_ident >/dev/null
	[ $? -eq 1 ]
}

# Puts back what was there before this attempt. Returns 1, and leaves the
# backup, when any part fails, a daemon that ran before does not answer
# again included.
rollback() {
	set_stage rollback || echo_date "恢复照常进行"
	if ! daemon_gone; then
		echo_date "新版本的守护进程没有退出，未恢复旧文件"
		return 1
	fi
	_rb=0
	restore_config || {
		echo_date "恢复配置文件失败"
		_rb=1
	}
	restore_files || {
		echo_date "恢复插件文件失败"
		_rb=1
	}
	restore_dbus || {
		echo_date "恢复 dbus 设置失败"
		_rb=1
	}
	[ "${_rb}" = 0 ] || return 1
	echo_date "已恢复安装前的配置、文件和 dbus 设置"
	if [ "${WAS_RUNNING}" = 1 ]; then
		sh "${SCRIPTS}/ratatoskr_config.sh" start
		if ! old_daemon_ok; then
			echo_date "原 Ratatoskr 服务没有重新启动，恢复没有完成"
			return 1
		fi
		echo_date "原 Ratatoskr 服务已重新启动"
	fi
	return 0
}

# shellcheck disable=SC2317,SC2329
on_exit() {
	_rc=$?
	# A signal must not cut the rollback short. It is caught, not ignored:
	# an ignored signal stays ignored in the daemon the rollback starts.
	trap ':' INT TERM
	if [ "${TAKING_OVER}" = 1 ]; then
		# The restore from an earlier install's backup was not confirmed:
		# the backup and a lock that names it, with the original migration
		# token, stay for the next install to take over again.
		echo_date "用上次的备份恢复没有完成，备份保留在 ${STAGE}"
		LOCK_BACKUP="${STAGE}"
		LOCK_MIGRATED_BY="${MIGRATED_BY}"
		set_stage rollback_failed || echo_date "安装锁仍指向备份 ${STAGE}"
		LOCK_HELD=0
	elif [ "${_rc}" -ne 0 ] && [ "${DIRTY}" = 1 ]; then
		if rollback; then
			rm -rf "${OWN_STAGE}"
		else
			echo_date "恢复没有全部完成，备份保留在 ${STAGE}"
			# The lock stays with the backup: the next install takes it
			# over and restores from it first; uninstall waits for that.
			set_stage rollback_failed || echo_date "安装锁仍指向备份 ${STAGE}"
			LOCK_HELD=0
		fi
	else
		if [ "${_rc}" -ne 0 ] && [ "${STOPPED_OLD}" = 1 ]; then
			sh "${SCRIPTS}/ratatoskr_config.sh" start || echo_date "原 Ratatoskr 服务没有启动，请到插件页面查看"
		fi
		[ -z "${OWN_STAGE}" ] || rm -rf "${OWN_STAGE}"
	fi
	life_release
	[ "${LOCK_HELD}" = 0 ] || lock_release
	exit "${_rc}"
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# No start, stop, watchdog, start_nat, enable or disable runs from here on;
# those that already run end first. The installer's own commands share
# the lock (RATATOSKR_LIFE_TOKEN).
life_take 120 || fail "另一个启停操作一直没有结束，退出安装"

# --- an install that stopped half-way ---------------------------------------------

if [ "${TAKING_OVER}" = 1 ]; then
	echo_date "上次安装没有完成，先用它的备份恢复"
	WAS_RUNNING=$(sed -n 's/^was_running=//p' "${STAGE}/meta" 2>/dev/null)
	rollback || fail "用上次的备份恢复失败，备份保留在 ${STAGE}，已中止安装"
	LOCK_BACKUP=''
	LOCK_MIGRATED_BY=''
	set_stage recovered || fail "无法在 ${LOCK}/owner 记录恢复结果，备份保留在 ${STAGE}，已中止安装"
	TAKING_OVER=0
	rm -rf "${STAGE}"
	STAGE=''
	WAS_RUNNING=0
	MIGRATED_BY="${RATATOSKR_LOCK_TOKEN}"
fi

# --- wait for page requests, find the old daemon -------------------------------------

rpc_wait || fail "插件页面的请求还在执行，请稍后再安装"

UPGRADE=0
[ "$(dbus get softcenter_module_ratatoskr_install 2>/dev/null)" = 1 ] && UPGRADE=1
[ -x "${BIN}/ratatoskrctl" ] && UPGRADE=1

OLD_BOOT=''
if [ -x "${CTL}" ]; then
	_i=0
	while :; do
		daemon_state
		_st=$?
		[ "${_st}" = 4 ] || break
		[ "${_i}" -lt 20 ] || break
		sleep 1
		_i=$((_i + 1))
	done
	case "${_st}" in
	0 | 5) WAS_RUNNING=1 ;;
	3) ;;
	*) fail "无法确认 Ratatoskr 守护进程的状态，已中止安装" ;;
	esac
	OLD_BOOT=$("${CTL}" status --json 2>/dev/null | sed -n 's/.*"boot_id":"\([0-9a-f]*\)".*/\1/p')
fi

STAGE="${RUN_DIR}/install.$$"
# shellcheck disable=SC2034
LOCK_BACKUP="${STAGE}"
backup || fail "备份现有文件失败，退出安装"
set_stage backed_up || fail "退出安装"

# --- stop the old daemon (DNAT stays) -----------------------------------------

if [ "${WAS_RUNNING}" = 1 ]; then
	echo_date "正在停止运行中的 Ratatoskr..."
	STOPPED_OLD=1
	daemon_stop || fail "停止 Ratatoskr 失败，已中止升级"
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
	case "$("${BIN}/ratatoskrctl" version 2>/dev/null)" in
	"ratatoskrctl ${VERSION} "* | "ratatoskrctl ${VERSION}") return 0 ;;
	esac
	return 1
}

set_stage files || fail "退出安装"
DIRTY=1
install_files || fail "复制插件文件失败，正在恢复"

# --- software center registration --------------------------------------------

set_stage dbus || fail "正在恢复"
_en=$(dbus_read ratatoskr_enable)
case $? in
0) [ -n "${_en}" ] || dbus_put ratatoskr_enable 0 || fail "写入 dbus 失败，正在恢复" ;;
1) dbus_put ratatoskr_enable 0 || fail "写入 dbus 失败，正在恢复" ;;
*) fail "读取 dbus 失败，正在恢复" ;;
esac
if ! dbus_put softcenter_module_ratatoskr_install 1 ||
	! dbus_put softcenter_module_ratatoskr_name ratatoskr ||
	! dbus_put softcenter_module_ratatoskr_title Ratatoskr ||
	! dbus_put softcenter_module_ratatoskr_version "${VERSION}" ||
	! dbus_put softcenter_module_ratatoskr_description "STUN 内网穿透：维护公网映射和端口转发，通知并同步下游应用"; then
	fail "写入 dbus 失败，正在恢复"
fi

# --- start --------------------------------------------------------------------

# The daemon that answers is the one just installed: its version, a new
# boot ID, and its PID runs ratatoskrd.
new_daemon_ok() {
	_nd=$("${CTL}" ping --json 2>/dev/null) || return 1
	case "${_nd}" in
	*"\"version\":\"${VERSION}\""*) ;;
	*) return 1 ;;
	esac
	_nd_boot=$(printf '%s\n' "${_nd}" | sed -n 's/.*"boot_id":"\([0-9a-f]*\)".*/\1/p')
	if [ -z "${_nd_boot}" ] || [ "${_nd_boot}" = "${OLD_BOOT}" ]; then
		return 1
	fi
	_nd_pid=$(printf '%s\n' "${_nd}" | sed -n 's/.*"pid":\([0-9]*\).*/\1/p')
	if [ -z "${_nd_pid}" ] || ! proc_alive "${_nd_pid}"; then
		return 1
	fi
	case "$(proc_cmdline "${_nd_pid}")" in
	*ratatoskrd*) return 0 ;;
	esac
	return 1
}

set_stage start || fail "正在恢复"
enable_state
case $? in
0)
	echo_date "正在启动 Ratatoskr..."
	if ! sh "${SCRIPTS}/ratatoskr_config.sh" start || ! new_daemon_ok; then
		[ "${WAS_RUNNING}" = 1 ] && fail "新版本没有启动，正在恢复旧版本"
		echo_date "Ratatoskr 没有启动，请到插件页面查看"
	fi
	;;
1) ;;
*) fail "读取 dbus 失败，正在恢复" ;;
esac
# A firewall rebuild during the install left its start_nat to us.
if [ -e "${LOCK}/start_nat" ]; then
	sh "${SCRIPTS}/ratatoskr_config.sh" start_nat || echo_date "重新应用 DNAT 失败，请到插件页面查看"
fi

DIRTY=0
set_stage finished || echo_date "安装已完成"
# Request files a page leaves behind go even while the plugin is disabled.
prune_add || fail "插件已安装，但清理任务 ${PRUNE} 注册失败，启动时将重试"
if [ "${UPGRADE}" = 1 ]; then
	echo_date "Ratatoskr ${VERSION} 升级完成"
elif [ -f "${CONFIG_DIR}/config.json" ]; then
	echo_date "Ratatoskr ${VERSION} 安装完成，已读取保留的配置，请到插件页面启用"
else
	echo_date "Ratatoskr ${VERSION} 安装完成，请到插件页面添加规则后启用"
fi
exit 0
