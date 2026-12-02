#!/bin/sh
# Ratatoskr uninstaller, installed as /koolshare/scripts/uninstall_ratatoskr.sh.
# Stops the daemon, removes the DNAT chains, the watchdog, the files and the
# dbus keys. The configuration directory stays: it holds the rules and the
# notification secrets, and a reinstall picks it up again.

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

CTL="${KSROOT}/bin/ratatoskrctl"
CONFIG_DIR="${KSROOT}/configs/ratatoskr"

mkdir -p "${RUN_DIR}" && chmod 700 "${RUN_DIR}"
LOCK="${RUN_DIR}/install.lock"
if ! mkdir "${LOCK}" 2>/dev/null; then
	echo_date "另一个安装或卸载正在进行（${LOCK}），退出卸载"
	exit 1
fi
trap 'rmdir "${LOCK}" 2>/dev/null' EXIT

echo_date "正在卸载 Ratatoskr..."
cru d ratatoskr_watchdog >/dev/null 2>&1
if [ -x "${CTL}" ]; then
	"${CTL}" stop >/dev/null 2>&1
	if "${CTL}" status --json 2>/dev/null | grep -q '"pid"'; then
		echo_date "Ratatoskr 守护进程没有停止，已中止卸载，请稍后重试"
		exit 1
	fi
	if ! "${CTL}" fw-clear >/dev/null 2>&1; then
		echo_date "删除 DNAT 链失败，已中止卸载，请稍后重试"
		exit 1
	fi
fi

rm -f "${KSROOT}/init.d/S99ratatoskr.sh" "${KSROOT}/init.d/N99ratatoskr.sh" \
	"${KSROOT}/bin/ratatoskrd" "${CTL}" \
	"${KSROOT}/scripts/ratatoskr_config.sh" \
	"${KSROOT}/webs/Module_ratatoskr.asp" "${KSROOT}/webs/.ratatoskr.new."* \
	"${KSROOT}/res/icon-ratatoskr.png" "${KSROOT}/res/.ratatoskr.new."* \
	"${UPLOAD_DIR}/ratatoskr_status.json" "${UPLOAD_DIR}/ratatoskr_rpc_"*
for f in "${KSROOT}/res"/ratatoskr-app.*; do
	if printf '%s\n' "${f##*/}" | grep -Eq '^ratatoskr-app\.[0-9a-f]{20}\.(js|css)$'; then
		rm -f "${f}"
	fi
done
rm -rf "${KSROOT}/ratatoskr"

for prefix in ratatoskr_ softcenter_module_ratatoskr_; do
	dbus list "${prefix}" 2>/dev/null | while IFS='=' read -r key _; do
		case "${key}" in
		"${prefix}"*) dbus remove "${key}" >/dev/null 2>&1 ;;
		esac
	done
done

# Everything in the run directory but the lock this script holds.
for f in "${RUN_DIR}"/* "${RUN_DIR}"/.[!.]*; do
	[ "${f}" = "${LOCK}" ] || rm -rf "${f}"
done
rm -f "${KSROOT}/scripts/uninstall_ratatoskr.sh"

if [ -d "${CONFIG_DIR}" ]; then
	echo_date "Ratatoskr 卸载完成。配置目录 ${CONFIG_DIR} 已保留（含规则和通知密钥），不再需要时可手动删除"
else
	echo_date "Ratatoskr 卸载完成"
fi
exit 0
