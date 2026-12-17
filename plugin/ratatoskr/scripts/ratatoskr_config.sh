#!/bin/sh
# Ratatoskr entry point. KoolCenter runs
#   /koolshare/init.d/S99ratatoskr.sh start       after the WAN comes up
#   /koolshare/init.d/N99ratatoskr.sh start_nat   after a firewall rebuild
# and the installer links both to this file. The page's one action is
#   ratatoskr_config.sh <request id> rpc:<rid>:<target>:<s|a>:<zh|en>
# with the input in /tmp/upload/ratatoskr_rpc_<rid>.req and the result in
# /tmp/upload/ratatoskr_rpc_<rid>.json (docs/dev/ui-rpc.md).
# Other commands: stop | restart | watchdog | prune.
# install.sh and uninstall.sh source this file with RATATOSKR_NO_MAIN=1 for
# the daemon and lock helpers. Starts, stops, the watchdog, start_nat,
# enable, disable, install and uninstall each hold the lifecycle lock.
# The RPC bridge is adapted from heimdall (MIT).

KSROOT="${RATATOSKR_KSROOT:-/koolshare}"
# base.sh is sourced at the top level so that it sees $1 as the request ID.
if [ -f "${KSROOT}/scripts/base.sh" ]; then
	# shellcheck source=/dev/null
	. "${KSROOT}/scripts/base.sh"
fi
# The software center runs scripts with umask 0.
umask 022

RUN_DIR="${RATATOSKR_RUN:-/tmp/ratatoskr-run}"
UPLOAD_DIR="${RATATOSKR_UPLOAD:-/tmp/upload}"
CTL="${KSROOT}/bin/ratatoskrctl"
# A symlink to ratatoskrctl: the name selects the daemon.
DAEMON="${KSROOT}/bin/ratatoskrd"
SELF="${KSROOT}/scripts/ratatoskr_config.sh"
WATCHDOG=ratatoskr_watchdog
PRUNE=ratatoskr_prune
# Held by install.sh and uninstall.sh while they change the plugin.
LOCK="${RUN_DIR}/install.lock"
# Held by one lifecycle step at a time (see life_take).
LIFE="${RUN_DIR}/lifecycle.lock"
export RATATOSKR_KSROOT="${KSROOT}" RATATOSKR_RUN="${RUN_DIR}" RATATOSKR_UPLOAD="${UPLOAD_DIR}"

note() {
	logger -t ratatoskr "$*" 2>/dev/null
	return 0
}

# The value of dbus key $1. Returns 0 when the key exists (the value may be
# empty), 1 when it does not, 2 when dbus fails.
dbus_read() {
	_dr=$(dbus list "$1" 2>/dev/null) || return 2
	printf '%s\n' "${_dr}" | grep -q "^$1=" || return 1
	dbus get "$1" 2>/dev/null || return 2
}

# 0 when ratatoskr_enable is 1, 1 when it is something else or missing, 2
# when dbus cannot be read (nothing may be decided on it).
enable_state() {
	_es=$(dbus_read ratatoskr_enable)
	case $? in
	0)
		[ "${_es}" = 1 ]
		return
		;;
	1) return 1 ;;
	esac
	return 2
}

now() {
	date +%s
}

# --- processes -----------------------------------------------------------------

# The fields of /proc/<pid>/stat after the command name: 1 is the state,
# 20 the start time in clock ticks.
proc_field() {
	sed 's/.*) //' "/proc/$1/stat" 2>/dev/null | cut -d' ' -f"$2"
}

# PID $1 runs (a zombie does not).
proc_alive() {
	_pa=$(proc_field "$1" 1)
	[ -n "${_pa}" ] && [ "${_pa}" != Z ]
}

proc_cmdline() {
	tr '\0' ' ' <"/proc/$1/cmdline" 2>/dev/null
}

proc_exe() {
	if type readlink >/dev/null 2>&1; then
		readlink "/proc/$1/exe" 2>/dev/null
	else
		# shellcheck disable=SC2012
		ls -l "/proc/$1/exe" 2>/dev/null | sed 's/.* -> //'
	fi
}

# Prints "<pid> <start time>" when PID $1 is the Ratatoskr daemon: its
# executable is the installed ratatoskrctl (or that file, replaced since)
# and its command line names ratatoskrd. Returns 1 when PID $1 does not run
# or is no Ratatoskr process at all, 2 when it may be one but cannot be
# confirmed.
daemon_ident_of() {
	proc_alive "$1" || return 1
	case "$(proc_cmdline "$1")" in
	*ratatoskrd*) ;;
	*ratatoskr*) return 2 ;;
	*) return 1 ;;
	esac
	_di_bin=$(cd "${KSROOT}/bin" 2>/dev/null && pwd -P) || return 2
	case "$(proc_exe "$1")" in
	"${_di_bin}/ratatoskrctl" | "${_di_bin}/ratatoskrctl (deleted)") ;;
	*) return 2 ;;
	esac
	_di_start=$(proc_field "$1" 20)
	[ -n "${_di_start}" ] || return 2
	printf '%s %s\n' "$1" "${_di_start}"
}

# daemon_ident_of for the PID in the pid file.
daemon_ident() {
	_dp=$(cat "${RUN_DIR}/ratatoskrd.pid" 2>/dev/null)
	case "${_dp}" in
	'' | *[!0-9]*) return 1 ;;
	esac
	daemon_ident_of "${_dp}"
}

# What the daemon is doing, from `ratatoskrctl ping`: 0 running, 3 not
# running, 4 starting or stopping, 5 busy (it answers; every connection
# slot is taken), 6 refused (permission or protocol: it may run), 1 no
# answer (a timeout, or a socket nobody serves). Only 3 means "not
# running"; only 1 may be a hung daemon that daemon_kill may end.
daemon_state() {
	[ -x "${CTL}" ] || return 1
	_ds_out=$("${CTL}" ping --json 2>/dev/null)
	_ds_rc=$?
	case "${_ds_out}" in
	*'"running"'*)
		case "${_ds_rc}" in
		0 | 3 | 4 | 5) return "${_ds_rc}" ;;
		esac
		case "${_ds_out}" in
		*'"code":"busy"'*) return 5 ;;
		*'"code":"permission"'* | *'"code":"protocol"'*) return 6 ;;
		esac
		return 1
		;;
	esac
	# ratatoskrctl before 0.5 has no ping.
	_ds_out=$("${CTL}" status --json 2>/dev/null)
	case "${_ds_out}" in
	*'"pid"'*) return 0 ;;
	*'"running":false'*) return 3 ;;
	esac
	return 1
}

running() {
	daemon_state
}

# Ends a daemon that does not answer: TERM, then KILL after 5 seconds. Its
# identity (executable, command line, start time) is confirmed before each
# signal; a process that cannot be confirmed is left alone and reported.
daemon_kill() {
	_dk_id=$(daemon_ident)
	case $? in
	0) ;;
	1) return 0 ;;
	*)
		note "pid 文件指向的进程无法确认是 Ratatoskr 守护进程，没有结束它"
		return 1
		;;
	esac
	_dk_pid=${_dk_id%% *}
	kill "${_dk_pid}" 2>/dev/null
	_i=0
	while [ "${_i}" -lt 5 ] && proc_alive "${_dk_pid}"; do
		sleep 1
		_i=$((_i + 1))
	done
	if proc_alive "${_dk_pid}"; then
		if [ "$(daemon_ident_of "${_dk_pid}")" != "${_dk_id}" ]; then
			note "进程 ${_dk_pid} 已不是原来的守护进程，没有强制结束"
			return 1
		fi
		kill -9 "${_dk_pid}" 2>/dev/null
		sleep 1
	fi
	if proc_alive "${_dk_pid}"; then
		note "无法结束守护进程 ${_dk_pid}"
		return 1
	fi
	note "已结束无响应的守护进程 ${_dk_pid}"
	return 0
}

# 0 when cru lists job $1, 1 when it does not, 2 when cru cannot list:
# a failed listing is not an empty one.
cron_state() {
	_cs=$(cru l 2>/dev/null) || return 2
	printf '%s\n' "${_cs}" | grep -q "#$1#" && return 0
	return 1
}

# Removes job $1: 0 only when `cru d` succeeds and a listing that works
# shows the job gone.
cron_remove() {
	cru d "$1" >/dev/null 2>&1 || return 1
	cron_state "$1"
	[ $? -eq 1 ]
}

watchdog_add() {
	cru a "${WATCHDOG}" "*/5 * * * * sh ${SELF} watchdog" >/dev/null 2>&1
	watchdog_on
}

watchdog_remove() {
	cron_remove "${WATCHDOG}"
}

watchdog_on() {
	cron_state "${WATCHDOG}"
}

# The prune job removes request files a page left behind, also while the
# plugin is disabled and the watchdog is gone. It only deletes those files:
# it never starts the daemon, and it stays out of an install or uninstall.
prune_add() {
	cron_state "${PRUNE}" && return 0
	cru a "${PRUNE}" "*/5 * * * * sh ${SELF} prune" >/dev/null 2>&1
	cron_state "${PRUNE}"
}

# Starts the daemon unless it runs and waits until it answers, all within
# one deadline of 20 seconds. A daemon that never answers for 8 seconds
# and was not started here is ended first, when it is confirmed as ours; a
# busy one counts as running, and one that is starting, stopping or
# refuses the check is never ended. The daemon started for an install
# may convert the config for it (RATATOSKR_MIGRATE_TOKEN) and inherits no
# lock token.
daemon_start() {
	if [ ! -x "${CTL}" ] || [ ! -e "${DAEMON}" ]; then
		note "缺少 ${CTL}，无法启动"
		return 1
	fi
	_dst_begin=$(now)
	_dst_end=$((_dst_begin + 20))
	_dst_child=''
	while :; do
		daemon_state
		_dst_state=$?
		case "${_dst_state}" in
		0 | 5)
			[ -z "${_dst_child}" ] || note "守护进程已启动"
			return 0
			;;
		3)
			if [ -z "${_dst_child}" ]; then
				mkdir -p "${RUN_DIR}" && chmod 700 "${RUN_DIR}"
				(
					RATATOSKR_MIGRATE_TOKEN=''
					[ "$(lock_owner kind)" != install ] || RATATOSKR_MIGRATE_TOKEN="${RATATOSKR_LOCK_TOKEN:-}"
					export RATATOSKR_MIGRATE_TOKEN
					unset RATATOSKR_LOCK_TOKEN RATATOSKR_LIFE_TOKEN
					exec nohup "${DAEMON}"
				) </dev/null >/dev/null 2>>"${RUN_DIR}/ratatoskrd.err" &
				_dst_child=$!
			elif ! proc_alive "${_dst_child}"; then
				note "守护进程启动失败，见 ${RUN_DIR}/ratatoskrd.err"
				return 1
			fi
			;;
		1)
			# Starting (no socket yet), hung, or a stale pid file.
			if [ -z "${_dst_child}" ] && [ "$(($(now) - _dst_begin))" -ge 8 ]; then
				daemon_kill || return 1
				_dst_child=''
				if ! daemon_ident >/dev/null; then
					rm -f "${RUN_DIR}/ratatoskrd.pid"
				fi
			fi
			;;
		esac
		[ "$(now)" -lt "${_dst_end}" ] || break
		sleep 1
	done
	if [ "${_dst_state}" = 6 ]; then
		note "守护进程拒绝了检查（权限或协议错误），没有结束它"
	else
		note "守护进程没有在 20 秒内就绪（状态 ${_dst_state}），见 ${RUN_DIR}/ratatoskrd.err"
	fi
	return 1
}

# Waits up to $1 seconds for the daemon to be gone (state 3). A daemon that
# answers (running, starting, stopping or busy) is only waited for; one
# that refuses the check is never ended and ends the wait at once. Only a
# daemon that gives no answer at all for 8 seconds in a row is ended, and
# only when daemon_kill confirms its identity. Returns 1 when it may still
# run.
daemon_settle() {
	_dse_end=$(($(now) + $1))
	_dse_quiet=''
	while :; do
		_dse_at=$(now)
		daemon_state
		case $? in
		3) return 0 ;;
		6)
			note "守护进程拒绝了检查（权限或协议错误），没有结束它"
			return 1
			;;
		1)
			# No answer and no live process in the pid file (a zombie, or
			# a socket left behind): gone.
			daemon_ident >/dev/null
			[ $? -eq 1 ] && return 0
			[ -n "${_dse_quiet}" ] || _dse_quiet="${_dse_at}"
			if [ "$(($(now) - _dse_quiet))" -ge 8 ]; then
				daemon_kill || return 1
				_dse_quiet=''
			fi
			;;
		*) _dse_quiet='' ;;
		esac
		[ "$(now)" -lt "${_dse_end}" ] || break
		sleep 1
	done
	note "守护进程没有停止"
	return 1
}

# Stops the daemon and waits until it is gone, with the rules of
# daemon_settle. Returns 1 when it may still run.
daemon_stop() {
	[ -x "${CTL}" ] || return 1
	"${CTL}" stop >/dev/null 2>&1
	daemon_settle 10
}

# Removes the DNAT chains; ratatoskrctl reads the table back.
fw_clear() {
	if [ -x "${CTL}" ] && "${CTL}" fw-clear >/dev/null 2>&1; then
		return 0
	fi
	note "删除 DNAT 链失败"
	return 1
}

# --- install and uninstall lock ----------------------------------------------------

# A value of the lock's owner file.
lock_owner() {
	sed -n "s/^$1=//p" "${LOCK}/owner" 2>/dev/null | head -n 1
}

# The lock's owner still runs: the PID it recorded is alive with the same
# start time and runs an install or uninstall script. A lock without an
# owner file counts as held for 60 seconds (mkdir and the owner file are
# two steps).
lock_live() {
	[ -d "${LOCK}" ] || return 1
	_ll_pid=$(lock_owner pid)
	if [ -z "${_ll_pid}" ]; then
		_ll_made=$(date -r "${LOCK}" +%s 2>/dev/null) || return 0
		[ "$(($(now) - _ll_made))" -lt 60 ]
		return
	fi
	[ "$(proc_field "${_ll_pid}" 20)" = "$(lock_owner start_time)" ] || return 1
	case "$(proc_cmdline "${_ll_pid}")" in
	*install*) return 0 ;;
	esac
	return 1
}

# An install or uninstall is changing the plugin, and this process is not
# part of it.
maintenance() {
	if [ -n "${RATATOSKR_LOCK_TOKEN:-}" ] && [ "${RATATOSKR_LOCK_TOKEN}" = "$(lock_owner token)" ]; then
		return 1
	fi
	lock_live
}

# Scan every displaced lock, including one orphaned before mkdir or
# lock_write. Publish the recovery pointer before releasing its last copy.
lock_take() {
	LOCK_BACKUP=''
	LOCK_MIGRATED_BY=''
	mkdir -p "${RUN_DIR}" && chmod 700 "${RUN_DIR}" || return 1
	if ! mkdir "${LOCK}" 2>/dev/null; then
		lock_live && return 1
		_stale="${RUN_DIR}/stale.$$.$(now)"
		[ ! -e "${_stale}" ] || return 1
		mv "${LOCK}" "${_stale}" 2>/dev/null || return 1
		mkdir "${LOCK}" 2>/dev/null || return 1
	fi
	trap 'if [ ! -f "${LOCK}/owner" ]; then lock_release; fi' EXIT
	RATATOSKR_LOCK_TOKEN="$$.$(proc_field $$ 20).$(now)"
	export RATATOSKR_LOCK_TOKEN
	_stage=start
	for _s in "${RUN_DIR}"/stale.*; do
		[ -d "${_s}" ] || continue
		if _backup=$(lock_unresolved "${_s}/owner"); then
			[ -z "${LOCK_BACKUP}" ] || [ "${LOCK_BACKUP}" = "${_backup}" ] || return 1
			LOCK_BACKUP="${_backup}"
			LOCK_MIGRATED_BY=$(sed -n 's/^migrated_by=//p' "${_s}/owner" | head -n 1)
			[ -n "${LOCK_MIGRATED_BY}" ] || LOCK_MIGRATED_BY=$(sed -n 's/^token=//p' "${_s}/owner" | head -n 1)
			[ -n "${LOCK_MIGRATED_BY}" ] || return 1
			_stage=rollback_failed
		fi
	done
	lock_write "$1" "${_stage}" || return 1
	trap - EXIT
	for _s in "${RUN_DIR}"/stale.*; do
		[ ! -d "${_s}" ] || rm -rf "${_s}" || return 1
	done
}

# Rewrites the owner file: kind $1, stage $2, the rollback backup in
# LOCK_BACKUP, and in LOCK_MIGRATED_BY the token of the install whose
# conversion that backup may undo (kept across takeovers).
lock_write() {
	{
		printf 'pid=%s\n' "$$"
		printf 'kind=%s\n' "$1"
		printf 'started=%s\n' "${LOCK_STARTED:=$(now)}"
		printf 'start_time=%s\n' "$(proc_field $$ 20)"
		printf 'stage=%s\n' "$2"
		printf 'token=%s\n' "${RATATOSKR_LOCK_TOKEN}"
		printf 'backup=%s\n' "${LOCK_BACKUP:-}"
		printf 'migrated_by=%s\n' "${LOCK_MIGRATED_BY:-}"
	} >"${LOCK}/owner.tmp" && mv -f "${LOCK}/owner.tmp" "${LOCK}/owner"
}

lock_release() {
	rm -f "${LOCK}/owner" "${LOCK}/owner.tmp" "${LOCK}/start_nat"
	rmdir "${LOCK}" 2>/dev/null
}

# The backup of an install that did not finish, from its owner file $1:
# printed when the install stopped at a stage that needs a restore and the
# backup is complete.
lock_unresolved() {
	_lu_stage=$(sed -n 's/^stage=//p' "$1" 2>/dev/null | head -n 1)
	_lu_backup=$(sed -n 's/^backup=//p' "$1" 2>/dev/null | head -n 1)
	case "${_lu_stage}" in
	files | dbus | start | rollback | rollback_failed) ;;
	*) return 1 ;;
	esac
	if [ -z "${_lu_backup}" ] || [ ! -f "${_lu_backup}/complete" ]; then
		return 1
	fi
	printf '%s\n' "${_lu_backup}"
}

# A page request still running (ratatoskrctl ui-rpc). The pattern does not
# match its own grep.
rpc_busy() {
	for _f in /proc/[0-9]*/cmdline; do
		grep -q 'ui-rp[c]' "${_f}" 2>/dev/null && return 0
	done
	return 1
}

# Waits up to 30 seconds for page requests to end.
rpc_wait() {
	_rw=0
	while rpc_busy; do
		[ "${_rw}" -lt 30 ] || return 1
		sleep 1
		_rw=$((_rw + 1))
	done
	return 0
}

# --- lifecycle lock --------------------------------------------------------------

life_owner() {
	sed -n "s/^$1=//p" "${LIFE}/owner" 2>/dev/null | head -n 1
}

# The lifecycle lock's owner runs: the PID it recorded is alive with the
# same start time. A lock without an owner file counts as held for 60
# seconds (mkdir and the owner file are two steps).
life_live() {
	[ -d "${LIFE}" ] || return 1
	_lv_pid=$(life_owner pid)
	if [ -z "${_lv_pid}" ]; then
		_lv_made=$(date -r "${LIFE}" +%s 2>/dev/null) || return 0
		[ "$(($(now) - _lv_made))" -lt 60 ]
		return
	fi
	proc_alive "${_lv_pid}" && [ "$(proc_field "${_lv_pid}" 20)" = "$(life_owner start_time)" ]
}

# Removes a lock whose owner is gone. One process at a time does it (the
# .takeover directory), and only after it has seen the owner gone again.
life_reclaim() {
	if ! mkdir "${LIFE}.takeover" 2>/dev/null; then
		_lr_made=$(date -r "${LIFE}.takeover" +%s 2>/dev/null) || return 0
		[ "$(($(now) - _lr_made))" -lt 60 ] || rmdir "${LIFE}.takeover" 2>/dev/null
		return 0
	fi
	if ! life_live; then
		rm -rf "${LIFE}"
		note "已接管残留的启停锁"
	fi
	rmdir "${LIFE}.takeover" 2>/dev/null
	return 0
}

# Takes the lifecycle lock, waiting up to $1 seconds: one start, stop,
# restart, watchdog, start_nat, enable, disable, install or uninstall at a
# time. A process the holder started (RATATOSKR_LIFE_TOKEN) shares its
# lock. Returns 1 while another step holds it.
life_take() {
	LIFE_SHARED=0
	if [ -n "${RATATOSKR_LIFE_TOKEN:-}" ] && [ "$(life_owner token)" = "${RATATOSKR_LIFE_TOKEN}" ]; then
		LIFE_SHARED=1
		return 0
	fi
	if ! mkdir -p "${RUN_DIR}" || ! chmod 700 "${RUN_DIR}"; then
		return 1
	fi
	_lt_end=$(($(now) + $1))
	while ! mkdir "${LIFE}" 2>/dev/null; do
		life_live || life_reclaim
		[ "$(now)" -lt "${_lt_end}" ] || return 1
		sleep 1
	done
	RATATOSKR_LIFE_TOKEN="$$.$(proc_field $$ 20).$(now)"
	export RATATOSKR_LIFE_TOKEN
	if ! {
		printf 'pid=%s\n' "$$"
		printf 'start_time=%s\n' "$(proc_field $$ 20)"
		printf 'token=%s\n' "${RATATOSKR_LIFE_TOKEN}"
	} >"${LIFE}/owner.tmp" || ! mv -f "${LIFE}/owner.tmp" "${LIFE}/owner"; then
		rm -rf "${LIFE}"
		return 1
	fi
	return 0
}

life_release() {
	[ "${LIFE_SHARED:-0}" = 1 ] && return 0
	if [ -n "${RATATOSKR_LIFE_TOKEN:-}" ] && [ "$(life_owner token)" = "${RATATOSKR_LIFE_TOKEN}" ]; then
		rm -f "${LIFE}/owner" "${LIFE}/owner.tmp"
		rmdir "${LIFE}" 2>/dev/null
	fi
	unset RATATOSKR_LIFE_TOKEN
	return 0
}

# --- hooks -----------------------------------------------------------------------

# Starts the daemon and the watchdog when the plugin is enabled. The caller
# holds the lifecycle lock; enable and maintenance are read under it.
start_locked() {
	if maintenance; then
		note "安装或卸载正在进行，暂不启动"
		return 0
	fi
	enable_state
	case $? in
	0) ;;
	1) prune_ensure; return $? ;;
	*)
		note "无法读取 ratatoskr_enable，暂不启动"
		return 1
		;;
	esac
	watchdog_add
	daemon_start
}

hook_start() {
	if maintenance; then
		note "安装或卸载正在进行，暂不启动"
		return 0
	fi
	if ! life_take 30; then
		note "另一个启停操作还没有结束，暂不启动"
		return 1
	fi
	start_locked
	_hs=$?
	life_release
	return "${_hs}"
}

# A firewall rebuild drops the plugin's chains: apply them again. Without
# a daemon this uses the saved state. During an install the installer does
# it at the end.
hook_start_nat() {
	if ! maintenance && life_take 60; then
		if ! maintenance; then
			_hn=0
			enable_state
			case $? in
			0)
				if [ -x "${CTL}" ] && ! "${CTL}" fw-apply >/dev/null 2>&1; then
					note "start_nat：重新应用 DNAT 失败"
					_hn=1
				fi
				;;
			1) ;;
			*)
				note "start_nat：无法读取 ratatoskr_enable，没有重新应用 DNAT"
				_hn=1
				;;
			esac
			life_release
			return "${_hn}"
		fi
		life_release
	elif ! maintenance; then
		note "start_nat：另一个启停操作一直没有结束，没有重新应用 DNAT"
		return 1
	fi
	: >"${LOCK}/start_nat" 2>/dev/null
	note "安装或卸载正在进行，start_nat 留到安装结束后执行"
	return 0
}

hook_watchdog() {
	rpc_prune
	maintenance && return 0
	life_take 10 || return 0
	if ! maintenance; then
		enable_state
		case $? in
		0)
			daemon_state
			case $? in
			0 | 4 | 5) ;;
			6) note "守护进程拒绝了看门狗的检查（权限或协议错误），没有处理" ;;
			*)
				note "守护进程没有响应，正在检查并重新启动"
				daemon_start
				;;
			esac
			;;
		1) watchdog_remove ;;
		*) note "看门狗：无法读取 ratatoskr_enable，这次不处理" ;;
		esac
	fi
	life_release
	return 0
}

# --- page requests ---------------------------------------------------------

# Envelope $2 into result file $1, whole: .tmp, then a rename.
rpc_put() {
	printf '%s\n' "$2" >"$1.tmp" && mv -f "$1.tmp" "$1"
}

# Error code $4 of request $2 for target $3 into $1.
rpc_error() {
	rpc_put "$1" "{\"v\":1,\"rid\":\"$2\",\"target\":\"$3\",\"state\":\"error\",\"error\":{\"code\":\"$4\"}}"
}

rpc_done() {
	rpc_put "$1" "{\"v\":1,\"rid\":\"$2\",\"target\":\"$3\",\"state\":\"done\",\"data\":$4}"
}

# `ui-rpc` with the input file $5 on standard input. The file is unlinked
# as soon as it is open.
rpc_call() {
	# shellcheck disable=SC2094
	{
		[ "$5" = /dev/null ] || rm -f "$5"
		"${CTL}" ui-rpc --rid "$2" --target "$3" --lang "$4" <&3 3<&- >/dev/null 2>&1
	} 3<"$5"
}

# A result that is missing or still running means ratatoskrctl crashed. Only
# the start of the file counts.
rpc_guard() {
	if [ ! -s "$1" ] || grep -q "^{\"v\":1,\"rid\":\"$2\",\"target\":\"$3\",\"state\":\"running\"" "$1"; then
		rpc_error "$1" "$2" "$3" bridge_crashed
		note "页面请求 $3 没有结果"
	fi
}

prune_ensure() {
	prune_add && return 0
	note "没有加上清理页面请求文件的定时任务"
	return 1
}

# "running", "starting", "stopped" or "unknown".
rpc_daemon() {
	daemon_state
	case $? in
	0 | 5) echo running ;;
	3) echo stopped ;;
	4) echo starting ;;
	*) echo unknown ;;
	esac
}

# Sets dbus key $1 to $2 and reads it back. A read that fails is a failure,
# not an empty value; an empty value may read back as a missing key.
dbus_put() {
	dbus set "$1=$2" >/dev/null 2>&1 || return 1
	_dpv=$(dbus_read "$1")
	case $? in
	0) [ "${_dpv}" = "$2" ] ;;
	1) [ -z "$2" ] ;;
	*) return 1 ;;
	esac
}

# enable and disable change the service, so the bridge does them itself,
# under the lifecycle lock: no watchdog, start or start_nat runs between
# them, and the result is checked before the lock goes. The result says
# what each part did; `ok` is false and `code` names the first part that
# failed.
rpc_service() {
	if ! life_take 30; then
		rpc_error "$1" "$2" "$3" bridge_busy
		return 0
	fi
	if maintenance; then
		life_release
		rpc_error "$1" "$2" "$3" bridge_maintenance
		return 0
	fi
	rpc_service_locked "$@"
	life_release
}

rpc_service_locked() {
	_rs_code=''
	case "$4" in
	enable)
		dbus_put ratatoskr_enable 1 || {
			rpc_error "$1" "$2" "$3" bridge_dbus
			return 0
		}
		watchdog_add || _rs_code=watchdog_failed
		_rpc_expect=true
		daemon_start || _rs_code="${_rs_code:-start_failed}"
		_rs_daemon=$(rpc_daemon)
		_rs_data="\"enabled\":true,\"running\":$([ "${_rs_daemon}" = running ] && echo true || echo false),\"daemon\":\"${_rs_daemon}\""
		;;
	disable)
		dbus_put ratatoskr_enable 0 || {
			rpc_error "$1" "$2" "$3" bridge_dbus
			return 0
		}
		watchdog_remove || _rs_code=watchdog_failed
		_rpc_expect=false
		if [ ! -x "${CTL}" ]; then
			_rs_code=backend_missing
		fi
		daemon_stop || _rs_code="${_rs_code:-stop_failed}"
		_rs_fw=true
		fw_clear || {
			_rs_fw=false
			_rs_code="${_rs_code:-fw_clear_failed}"
		}
		rpc_prune
		# Read back under the lock: nothing can start it again in between.
		_rs_daemon=$(rpc_daemon)
		[ "${_rs_daemon}" = stopped ] || _rs_code="${_rs_code:-stop_failed}"
		_rs_data="\"enabled\":false,\"running\":$([ "${_rs_daemon}" = running ] && echo true || echo false),\"daemon\":\"${_rs_daemon}\""
		;;
	esac
	watchdog_on
	case $? in
	0) _wd=true ;;
	1) _wd=false ;;
	*) _wd=null ;;
	esac
	[ "${_wd}" = "${_rpc_expect}" ] || _rs_code="${_rs_code:-watchdog_failed}"
	_rs_data="${_rs_data},\"watchdog\":${_wd}"
	[ "$4" != disable ] || prune_ensure || _rs_code="${_rs_code:-prune_failed}"
	[ "$4" != disable ] || _rs_data="${_rs_data},\"fw_cleared\":${_rs_fw}"
	if [ -n "${_rs_code}" ]; then
		rpc_done "$1" "$2" "$3" "{${_rs_data},\"ok\":false,\"code\":\"${_rs_code}\"}"
	else
		rpc_done "$1" "$2" "$3" "{${_rs_data},\"ok\":true}"
	fi
}

# Request and input files a page left behind: requests after 2 minutes,
# moved inputs after 1. ratatoskrctl matches the exact names and takes
# regular files only; find is for a ratatoskrctl that cannot.
rpc_prune() {
	if [ -x "${CTL}" ] && "${CTL}" prune-rpc >/dev/null 2>&1; then
		return 0
	fi
	find "${UPLOAD_DIR}" -maxdepth 1 -type f -name 'ratatoskr_rpc_*.req' -mmin +2 -exec rm -f {} \; 2>/dev/null
	find "${RUN_DIR}" -maxdepth 1 -type f -name 'rpc_*.in' -mmin +1 -exec rm -f {} \; 2>/dev/null
	return 0
}

# rpc:<rid>:<target>:<s|a>:<zh|en>. The input is moved out of the upload
# directory first, so a failure leaves none behind.
rpc_action() {
	set -f
	_old_ifs="${IFS}"
	IFS=:
	# shellcheck disable=SC2086
	set -- $1
	IFS="${_old_ifs}"
	set +f
	_fields="$#" _rid="${2:-}" _target="${3:-}" _mode="${4:-}" _lang="${5:-}"
	case "${_rid}" in
	'' | *[!abcdefghijklmnopqrstuvwxyz0123456789]*) _rid='' ;;
	esac
	if [ -z "${_rid}" ] || [ "${#_rid}" -lt 10 ] || [ "${#_rid}" -gt 16 ]; then
		note "页面请求被拒绝：rid 无效"
		return 0
	fi
	_out="${UPLOAD_DIR}/ratatoskr_rpc_${_rid}.json"
	_req="${UPLOAD_DIR}/ratatoskr_rpc_${_rid}.req"
	mkdir -p "${RUN_DIR}" "${UPLOAD_DIR}" && chmod 700 "${RUN_DIR}"
	rpc_prune
	# A result of an earlier call with this rid must not pass for this one.
	rm -f "${_out}" "${_out}.tmp"
	# Only a name of [a-z0-9_] goes into the JSON.
	case "${_target}" in
	'' | *[!abcdefghijklmnopqrstuvwxyz0123456789_]*) _fields=0 _target='' ;;
	esac
	case "${_fields}:${_mode}" in
	4:s | 4:a | 5:s | 5:a) ;;
	*) _fields=0 ;;
	esac
	if [ "${_fields}" = 0 ] || [ -L "${_req}" ]; then
		rm -f "${_req}"
		rpc_error "${_out}" "${_rid}" "${_target}" bridge_bad_request
		return 0
	fi
	_in=/dev/null
	if [ -e "${_req}" ]; then
		_in="${RUN_DIR}/rpc_${_rid}.in"
		if ! mv -f "${_req}" "${_in}"; then
			rm -f "${_req}" "${_in}"
			rpc_error "${_out}" "${_rid}" "${_target}" bridge_io
			note "页面请求 ${_target} 的输入无法读取"
			return 0
		fi
	fi
	case "${_lang}" in
	zh | en) ;;
	*) _lang=zh ;;
	esac
	case "${_target}" in
	load | status | logs | events | doctor) ;;
	*)
		if maintenance; then
			[ "${_in}" = /dev/null ] || rm -f "${_in}"
			rpc_error "${_out}" "${_rid}" "${_target}" bridge_maintenance
			return 0
		fi
		;;
	esac
	case "${_target}" in
	enable | disable)
		[ "${_in}" = /dev/null ] || rm -f "${_in}"
		rpc_service "${_out}" "${_rid}" "${_target}" "${_target}"
		return 0
		;;
	esac
	if [ ! -x "${CTL}" ]; then
		[ "${_in}" = /dev/null ] || rm -f "${_in}"
		rpc_error "${_out}" "${_rid}" "${_target}" bridge_backend_missing
		return 0
	fi
	if [ "${_mode}" = s ]; then
		rpc_call "${_out}" "${_rid}" "${_target}" "${_lang}" "${_in}" || [ -s "${_out}" ] ||
			rpc_error "${_out}" "${_rid}" "${_target}" bridge_io
		rpc_guard "${_out}" "${_rid}" "${_target}"
		return 0
	fi
	rpc_put "${_out}" "{\"v\":1,\"rid\":\"${_rid}\",\"target\":\"${_target}\",\"state\":\"running\"}"
	# Nothing stays open to the web server: the POST ends now. The input is
	# opened here and unlinked; the background job reads it from fd 3.
	# shellcheck disable=SC2094
	{
		[ "${_in}" = /dev/null ] || rm -f "${_in}"
		(
			"${CTL}" ui-rpc --rid "${_rid}" --target "${_target}" --lang "${_lang}" <&3 3<&- >/dev/null 2>&1
			rpc_guard "${_out}" "${_rid}" "${_target}"
		) </dev/null >/dev/null 2>&1 &
	} 3<"${_in}" || rpc_error "${_out}" "${_rid}" "${_target}" bridge_io
}

# Tests source this file with RATATOSKR_NO_MAIN=1.
[ "${RATATOSKR_NO_MAIN:-0}" = 1 ] && return 0

case "${2:-}" in
rpc:*)
	rpc_action "$2"
	# Every POST ends with it, whatever happened.
	if type http_response >/dev/null 2>&1; then
		http_response "$1"
	fi
	exit 0
	;;
esac

case "${1:-}" in
start) hook_start ;;
start_nat) hook_start_nat ;;
stop | restart)
	if maintenance; then
		echo "安装或卸载正在进行，请结束后再试" >&2
		exit 1
	fi
	if ! life_take 30; then
		echo "另一个启停操作还没有结束，请稍后再试" >&2
		exit 1
	fi
	if maintenance; then
		life_release
		echo "安装或卸载正在进行，请结束后再试" >&2
		exit 1
	fi
	if [ "$1" = stop ]; then
		watchdog_remove
		daemon_stop && fw_clear
	else
		daemon_stop && start_locked
	fi
	_rc=$?
	rpc_prune
	life_release
	exit "${_rc}"
	;;
watchdog) hook_watchdog ;;
# The prune job (prune_add): request files only, never during an install or
# uninstall.
prune) maintenance || { rpc_prune; prune_ensure; } ;;
*)
	printf '%s\n' "用法：$0 start | start_nat | stop | restart | watchdog | prune | <请求 ID> rpc:<rid>:<目标>:<s|a>:<zh|en>" >&2
	exit 2
	;;
esac
