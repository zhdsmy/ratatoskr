#!/bin/sh
# Ratatoskr entry point. KoolCenter runs
#   /koolshare/init.d/S99ratatoskr.sh start       after the WAN comes up
#   /koolshare/init.d/N99ratatoskr.sh start_nat   after a firewall rebuild
# and the installer links both to this file. The page's one action is
#   ratatoskr_config.sh <request id> rpc:<rid>:<target>:<s|a>:<zh|en>
# with the input in /tmp/upload/ratatoskr_rpc_<rid>.req and the result in
# /tmp/upload/ratatoskr_rpc_<rid>.json (docs/dev/ui-rpc.md).
# Other commands: stop | restart | watchdog.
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
export RATATOSKR_KSROOT="${KSROOT}" RATATOSKR_RUN="${RUN_DIR}" RATATOSKR_UPLOAD="${UPLOAD_DIR}"

note() {
	logger -t ratatoskr "$*" 2>/dev/null
	return 0
}

enabled() {
	[ "$(dbus get ratatoskr_enable 2>/dev/null)" = "1" ]
}

# The daemon answers on its control socket.
running() {
	[ -x "${CTL}" ] && "${CTL}" status --json 2>/dev/null | grep -q '"pid"'
}

# The PID from the pid file when that process is ours.
daemon_pid() {
	_dp=$(cat "${RUN_DIR}/ratatoskrd.pid" 2>/dev/null)
	case "${_dp}" in
	'' | *[!0-9]*) return 1 ;;
	esac
	grep -q ratatoskr "/proc/${_dp}/cmdline" 2>/dev/null || return 1
	printf '%s\n' "${_dp}"
}

# Ends a daemon that no longer answers: TERM, then KILL after 5 seconds.
daemon_kill() {
	_dk=$(daemon_pid) || return 0
	kill "${_dk}" 2>/dev/null
	_i=0
	while [ "${_i}" -lt 5 ] && [ -d "/proc/${_dk}" ]; do
		sleep 1
		_i=$((_i + 1))
	done
	[ -d "/proc/${_dk}" ] && kill -9 "${_dk}" 2>/dev/null
	note "已结束无响应的守护进程 ${_dk}"
	return 0
}

watchdog_add() {
	cru a "${WATCHDOG}" "*/5 * * * * sh ${SELF} watchdog" >/dev/null 2>&1
}

watchdog_remove() {
	cru d "${WATCHDOG}" >/dev/null 2>&1
}

# Starts the daemon unless it runs; waits up to 10 seconds for its socket.
daemon_start() {
	running && return 0
	if [ ! -x "${CTL}" ] || [ ! -e "${DAEMON}" ]; then
		note "缺少 ${CTL}，无法启动"
		return 1
	fi
	daemon_kill
	mkdir -p "${RUN_DIR}" && chmod 700 "${RUN_DIR}"
	nohup "${DAEMON}" </dev/null >/dev/null 2>>"${RUN_DIR}/ratatoskrd.err" &
	_i=0
	while [ "${_i}" -lt 10 ]; do
		sleep 1
		if running; then
			note "守护进程已启动"
			return 0
		fi
		_i=$((_i + 1))
	done
	note "守护进程启动失败，见 ${RUN_DIR}/ratatoskrd.err"
	return 1
}

# Stops the daemon. DNAT stays unless $1 is "clear".
daemon_stop() {
	if [ -x "${CTL}" ]; then
		"${CTL}" stop >/dev/null 2>&1 || daemon_kill
	fi
	if [ "${1:-}" = clear ] && [ -x "${CTL}" ]; then
		"${CTL}" fw-clear >/dev/null 2>&1 || note "删除 DNAT 链失败"
	fi
	! running
}

hook_start() {
	enabled || return 0
	watchdog_add
	daemon_start
}

# A firewall rebuild drops the plugin's chains: apply them again. Without
# a daemon this uses the saved state.
hook_start_nat() {
	enabled || return 0
	[ -x "${CTL}" ] || return 0
	"${CTL}" fw-apply >/dev/null 2>&1 || note "start_nat：重新应用 DNAT 失败"
	return 0
}

hook_watchdog() {
	if ! enabled; then
		watchdog_remove
		return 0
	fi
	running && return 0
	note "守护进程未运行，正在重新启动"
	daemon_start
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

# `ui-rpc` with the input file $5 on standard input.
rpc_call() {
	"${CTL}" ui-rpc --rid "$2" --target "$3" --lang "$4" <"$5" >/dev/null 2>&1
	rm -f "$5"
}

# A result that is missing or still running means ratatoskrctl crashed. Only
# the start of the file counts.
rpc_guard() {
	if [ ! -s "$1" ] || grep -q "^{\"v\":1,\"rid\":\"$2\",\"target\":\"$3\",\"state\":\"running\"" "$1"; then
		rpc_error "$1" "$2" "$3" bridge_crashed
		note "页面请求 $3 没有结果"
	fi
}

rpc_bool() {
	if "$@"; then echo true; else echo false; fi
}

# enable and disable change the service, so the bridge does them itself.
rpc_service() {
	case "$4" in
	enable)
		dbus set ratatoskr_enable=1 >/dev/null 2>&1 || {
			rpc_error "$1" "$2" "$3" bridge_dbus
			return 0
		}
		watchdog_add
		daemon_start
		rpc_done "$1" "$2" "$3" "{\"enabled\":true,\"running\":$(rpc_bool running)}"
		;;
	disable)
		dbus set ratatoskr_enable=0 >/dev/null 2>&1 || {
			rpc_error "$1" "$2" "$3" bridge_dbus
			return 0
		}
		watchdog_remove
		daemon_stop clear
		rpc_done "$1" "$2" "$3" "{\"enabled\":false,\"running\":$(rpc_bool running)}"
		;;
	esac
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
	_in="${RUN_DIR}/rpc_${_rid}.in"
	if [ -f "${_req}" ]; then
		mv -f "${_req}" "${_in}" || : >"${_in}"
	else
		: >"${_in}"
	fi
	# Only a name of [a-z0-9_] goes into the JSON.
	case "${_target}" in
	'' | *[!abcdefghijklmnopqrstuvwxyz0123456789_]*) _fields=0 _target='' ;;
	esac
	case "${_fields}:${_mode}" in
	4:s | 4:a | 5:s | 5:a) ;;
	*)
		rm -f "${_in}"
		rpc_error "${_out}" "${_rid}" "${_target}" bridge_bad_request
		return 0
		;;
	esac
	case "${_lang}" in
	zh | en) ;;
	*) _lang=zh ;;
	esac
	case "${_target}" in
	enable | disable)
		rm -f "${_in}"
		rpc_service "${_out}" "${_rid}" "${_target}" "${_target}"
		return 0
		;;
	esac
	if [ ! -x "${CTL}" ]; then
		rm -f "${_in}"
		rpc_error "${_out}" "${_rid}" "${_target}" bridge_backend_missing
		return 0
	fi
	if [ "${_mode}" = s ]; then
		rpc_call "${_out}" "${_rid}" "${_target}" "${_lang}" "${_in}"
		rpc_guard "${_out}" "${_rid}" "${_target}"
		return 0
	fi
	rpc_put "${_out}" "{\"v\":1,\"rid\":\"${_rid}\",\"target\":\"${_target}\",\"state\":\"running\"}"
	# Nothing stays open to the web server: the POST ends now.
	(
		rpc_call "${_out}" "${_rid}" "${_target}" "${_lang}" "${_in}"
		rpc_guard "${_out}" "${_rid}" "${_target}"
	) </dev/null >/dev/null 2>&1 &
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
stop)
	watchdog_remove
	daemon_stop clear
	;;
restart)
	daemon_stop
	hook_start
	;;
watchdog) hook_watchdog ;;
*)
	printf '%s\n' "用法：$0 start | start_nat | stop | restart | watchdog | <请求 ID> rpc:<rid>:<目标>:<s|a>:<zh|en>" >&2
	exit 2
	;;
esac
