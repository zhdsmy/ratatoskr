#!/bin/sh
# Ratatoskr uninstaller, installed as /koolshare/scripts/uninstall_ratatoskr.sh.
# Waits for page requests and the lifecycle lock, then stops the daemon and
# removes the DNAT chains; only when both are confirmed does it remove the
# cru jobs, the files and the dbus keys, each checked. ratatoskrctl,
# ratatoskr_config.sh and this script go last, one at a time and only when
# everything else went, so a failed uninstall can run again, also when it
# stopped between those three. It refuses while an install that did not
# finish holds a backup. The configuration directory stays: it holds the
# rules and the notification secrets, and a reinstall picks it up again.

umask 022

KSROOT="${RATATOSKR_KSROOT:-/koolshare}"
RUN_DIR="${RATATOSKR_RUN:-/tmp/ratatoskr-run}"
UPLOAD_DIR="${RATATOSKR_UPLOAD:-/tmp/upload}"
export RATATOSKR_KSROOT="${KSROOT}" RATATOSKR_RUN="${RUN_DIR}" RATATOSKR_UPLOAD="${UPLOAD_DIR}"

echo_date() { echo "$@"; }
if [ -f "${KSROOT}/scripts/base.sh" ]; then
	# shellcheck source=/dev/null
	. "${KSROOT}/scripts/base.sh"
fi

CONFIG_DIR="${KSROOT}/configs/ratatoskr"
SCRIPT="${KSROOT}/scripts/ratatoskr_config.sh"

fail() {
	echo_date "$*"
	exit 1
}

# The run directory is removed file by file below: it must be a directory
# of our own (an absolute path named for Ratatoskr), not a shared one.
case "${RUN_DIR}" in
*/../* | */.. | */./* | */. | *//*) fail "运行目录 ${RUN_DIR} 无效，退出卸载" ;;
/*) ;;
*) fail "运行目录 ${RUN_DIR} 无效，退出卸载" ;;
esac
case "${RUN_DIR##*/}" in
*ratatoskr*) ;;
*) fail "运行目录 ${RUN_DIR} 不是 Ratatoskr 自己的目录，退出卸载" ;;
esac
[ ! -L "${RUN_DIR}" ] || fail "运行目录 ${RUN_DIR} 是符号链接，退出卸载"
if [ -e "${RUN_DIR}" ]; then
	# shellcheck disable=SC2012
	_owner=$(ls -ldn "${RUN_DIR}" 2>/dev/null | awk '{print $3}')
	if [ ! -d "${RUN_DIR}" ] || [ "${_owner}" != "$(id -u)" ]; then
		fail "运行目录 ${RUN_DIR} 不是当前用户的目录，退出卸载"
	fi
fi

UNINSTALL="${KSROOT}/scripts/uninstall_ratatoskr.sh"

# Everything an earlier run removes before the last three files is gone:
# the daemon's links and files, the cru jobs and the dbus keys. That run
# had stopped the daemon and removed the DNAT chains, and nothing can start
# the daemon again.
rest_gone() {
	for _p in "${KSROOT}/bin/ratatoskrd" "${KSROOT}/init.d/S99ratatoskr.sh" "${KSROOT}/init.d/N99ratatoskr.sh" \
		"${KSROOT}/webs/Module_ratatoskr.asp" "${KSROOT}/res/icon-ratatoskr.png" "${KSROOT}/ratatoskr"; do
		if [ -e "${_p}" ] || [ -L "${_p}" ]; then
			return 1
		fi
	done
	_rg=$(cru l 2>/dev/null) || return 1
	case "${_rg}" in
	*'#ratatoskr_watchdog#'* | *'#ratatoskr_prune#'*) return 1 ;;
	esac
	for _k in ratatoskr_ softcenter_module_ratatoskr_; do
		_rg=$(dbus list "${_k}" 2>/dev/null) || return 1
		if printf '%s\n' "${_rg}" | grep -q "^${_k}"; then
			return 1
		fi
	done
	return 0
}

finished() {
	if [ -d "${CONFIG_DIR}" ]; then
		echo_date "Ratatoskr 卸载完成。配置目录 ${CONFIG_DIR} 已保留（含规则和通知密钥），不再需要时可手动删除"
	else
		echo_date "Ratatoskr 卸载完成"
	fi
	exit 0
}

# An earlier run removed ratatoskrctl and ratatoskr_config.sh and stopped
# at this script: only it is left.
if [ ! -f "${SCRIPT}" ]; then
	if [ -e "${KSROOT}/bin/ratatoskrctl" ] || [ -d "${RUN_DIR}/install.lock" ] || ! rest_gone; then
		fail "缺少 ${SCRIPT}，无法确认守护进程已停止，已中止卸载"
	fi
	rm -f "${UNINSTALL}" 2>/dev/null
	[ ! -e "${UNINSTALL}" ] || fail "Ratatoskr 卸载没有完成，以下项目没有删除： ${UNINSTALL}"
	rmdir "${RUN_DIR}" 2>/dev/null
	finished
fi
# shellcheck disable=SC2034
RATATOSKR_NO_MAIN=1
# shellcheck source=/dev/null
. "${SCRIPT}" || fail "无法加载 ${SCRIPT}，已中止卸载"
unset RATATOSKR_NO_MAIN
type lock_take >/dev/null 2>&1 || fail "${SCRIPT} 版本不对，已中止卸载"

lock_take uninstall || fail "另一个安装或卸载正在进行（${LOCK}），退出卸载"
if [ -n "${LOCK_BACKUP}" ]; then
	fail "上次安装没有完成，备份在 ${LOCK_BACKUP}：请先重新运行安装包完成恢复，再卸载。已中止卸载"
fi
trap 'life_release; lock_release' EXIT

rpc_wait || fail "插件页面的请求还在执行，请稍后再卸载"
life_take 60 || fail "另一个启停操作还没有结束，请稍后再卸载"

echo_date "正在卸载 Ratatoskr..."

LEFT=''
# Removes $@ and notes every one that is still there.
remove() {
	for _r in "$@"; do
		[ -e "${_r}" ] || [ -L "${_r}" ] || continue
		rm -rf "${_r}" 2>/dev/null
		if [ -e "${_r}" ] || [ -L "${_r}" ]; then
			LEFT="${LEFT} ${_r}"
		fi
	done
}

# Leaves everything as it was and stops. The watchdog was not touched; a
# daemon that ran starts again.
abort() {
	echo_date "$*"
	if [ "${WAS_RUNNING}" = 1 ] && ! daemon_start; then
		echo_date "Ratatoskr 守护进程没有重新启动，看门狗会在 5 分钟内重试"
	fi
	echo_date "已中止卸载，插件文件和设置都没有删除，请稍后重试"
	exit 1
}

# The daemon and DNAT first; only when both are confirmed, the rest, each
# removal checked.
uninstall_rest() {
	WAS_RUNNING=0
	daemon_state
	case $? in
	0 | 5) WAS_RUNNING=1 ;;
	esac
	daemon_stop || abort "Ratatoskr 守护进程没有停止"
	fw_clear || abort "删除 DNAT 链失败"

	watchdog_remove || LEFT="${LEFT} cru:${WATCHDOG}"
	cron_remove "${PRUNE}" || LEFT="${LEFT} cru:${PRUNE}"

	remove "${KSROOT}/init.d/S99ratatoskr.sh" "${KSROOT}/init.d/N99ratatoskr.sh" \
		"${KSROOT}/bin/ratatoskrd" \
		"${KSROOT}/webs/Module_ratatoskr.asp" "${KSROOT}/webs/.ratatoskr.new."* \
		"${KSROOT}/res/icon-ratatoskr.png" "${KSROOT}/res/.ratatoskr.new."* \
		"${KSROOT}/ratatoskr" \
		"${UPLOAD_DIR}/ratatoskr_status.json" "${UPLOAD_DIR}/ratatoskr_rpc_"*
	for f in "${KSROOT}/res"/ratatoskr-app.*; do
		if printf '%s\n' "${f##*/}" | grep -Eq '^ratatoskr-app\.[0-9a-f]{20}\.(js|css)$'; then
			remove "${f}"
		fi
	done

	# Each key is removed and must read as gone; a listing that fails is a
	# failure, not an empty list.
	for prefix in ratatoskr_ softcenter_module_ratatoskr_; do
		if ! _list=$(dbus list "${prefix}" 2>/dev/null); then
			LEFT="${LEFT} dbus-list:${prefix}"
			continue
		fi
		for key in $(printf '%s\n' "${_list}" | sed -n "s/^\(${prefix}[A-Za-z0-9_]*\)=.*/\1/p"); do
			dbus remove "${key}" >/dev/null 2>&1 || LEFT="${LEFT} dbus-remove:${key}"
			dbus_read "${key}" >/dev/null
			[ $? -eq 1 ] || LEFT="${LEFT} dbus:${key}"
		done
	done
}

if [ -x "${CTL}" ]; then
	uninstall_rest
elif ! rest_gone; then
	fail "缺少 ${CTL}，无法停止守护进程和删除 DNAT 链，已中止卸载"
fi

# Only the files the plugin makes in its run directory. The install lock
# and the lifecycle lock this run holds are released last.
for f in "${RUN_DIR}"/ctl.sock "${RUN_DIR}"/ratatoskrd.pid "${RUN_DIR}"/ratatoskrd.err \
	"${RUN_DIR}"/ratatoskr.log "${RUN_DIR}"/ratatoskr.log.1 "${RUN_DIR}"/rpc_*.in \
	"${RUN_DIR}"/plex-link-* "${RUN_DIR}"/install.* "${RUN_DIR}"/uninstall.* \
	"${RUN_DIR}"/stale.* "${RUN_DIR}"/*.lock; do
	case "${f}" in
	"${LOCK}" | "${LIFE}") ;;
	*) remove "${f}" ;;
	esac
done

if [ -n "${LEFT}" ]; then
	echo_date "Ratatoskr 卸载没有完成，以下项目没有删除：${LEFT}"
	echo_date "修复后可再次运行 sh ${UNINSTALL}"
	exit 1
fi
# What a second run needs goes last, one at a time: ratatoskrctl, then
# ratatoskr_config.sh, then this script. The first that stays stops the
# rest, so the next run still has what it needs.
for f in "${CTL}" "${SCRIPT}" "${UNINSTALL}"; do
	remove "${f}"
	if [ -n "${LEFT}" ]; then
		echo_date "Ratatoskr 卸载没有完成，以下项目没有删除：${LEFT}"
		echo_date "修复后可再次运行 sh ${UNINSTALL}"
		exit 1
	fi
done
life_release
lock_release
trap - EXIT
rmdir "${RUN_DIR}" 2>/dev/null || echo_date "运行目录 ${RUN_DIR} 里还有其他文件，已保留"
finished
