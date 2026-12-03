#!/bin/sh
# Runs inside the BusyBox 1.25 ARM64 image (tests/install/run.sh copies it
# to /check). It fakes the firmware's dbus, cru, nvram, iptables and
# base.sh, then does what the software center and the page do: install,
# enable, save, start_nat, watchdog, upgrade, a failed upgrade that must
# roll back, disable and uninstall.
#
#   container.sh <package.tar.gz>
set -u

PKG="$1"
FW=/opt/fw
KS=/koolshare
SCRIPT="${KS}/scripts/ratatoskr_config.sh"
CTL="${KS}/bin/ratatoskrctl"
# ratatoskrctl gives its children a fixed PATH (/koolshare/bin:/usr/sbin:…),
# so the fake firmware commands live in /usr/sbin.
FWBIN=/usr/sbin
N=0

say() { echo "container: $*"; }
fail() {
	echo "container: FAIL: $*"
	for f in /tmp/ratatoskr-run/ratatoskrd.err /tmp/ratatoskr-run/ratatoskr.log; do
		[ -f "$f" ] && { echo "--- $f"; tail -n 20 "$f"; }
	done
	exit 1
}
ok() { N=$((N + 1)); say "ok ${N} - $*"; }

firmware() {
	mkdir -p "${FWBIN}" "${FW}/dbus" "${KS}/scripts" "${KS}/bin" "${KS}/init.d" "${KS}/res" "${KS}/webs" /tmp/upload
	cat >"${KS}/scripts/base.sh" <<'EOF'
alias echo_date='echo [fw]:'
http_response() { echo "$1" >/tmp/http_response; }
EOF
	cat >"${FWBIN}/dbus" <<'EOF'
#!/bin/sh
D=/opt/fw/dbus
case "$1" in
get) [ -f "$D/$2" ] && cat "$D/$2" && echo ;;
set) printf '%s' "${2#*=}" >"$D/${2%%=*}" ;;
remove) rm -f "$D/$2" ;;
list) for f in "$D/$2"*; do [ -f "$f" ] && echo "${f##*/}=$(cat "$f")"; done ;;
esac
exit 0
EOF
	cat >"${FWBIN}/cru" <<'EOF'
#!/bin/sh
C=/opt/fw/cron
touch "$C"
case "$1" in
a) grep -v "#$2#\$" "$C" >"$C.new"; mv "$C.new" "$C"; echo "$3 #$2#" >>"$C" ;;
d) grep -v "#$2#\$" "$C" >"$C.new"; mv "$C.new" "$C" ;;
l) cat "$C" ;;
esac
exit 0
EOF
	cat >"${FWBIN}/nvram" <<'EOF'
#!/bin/sh
case "$2" in
wan0_ifname | wan_ifname) echo eth0 ;;
wan0_proto | wan_proto) echo dhcp ;;
ntp_ready) echo 1 ;;
*) echo ;;
esac
EOF
	# Only the built-in chains exist and they are empty; changes succeed.
	cat >"${FWBIN}/iptables" <<'EOF'
#!/bin/sh
echo "iptables $*" >>/opt/fw/iptables.log
prev=""
for a in "$@"; do
	if [ "${prev}" = -S ]; then
		case "${a}" in
		PREROUTING | POSTROUTING | OUTPUT | INPUT | FORWARD) echo "-P ${a} ACCEPT"; exit 0 ;;
		*) echo "iptables: No chain/target/match by that name." >&2; exit 1 ;;
		esac
	fi
	prev="${a}"
done
exit 0
EOF
	cp "${FWBIN}/iptables" "${FWBIN}/conntrack"
	printf '#!/bin/sh\ncat >>/opt/fw/iptables.log\n' >"${FWBIN}/iptables-restore"
	# The image's BusyBox is amd64 (Docker Hub has no arm64 1.25); the
	# router and the package are aarch64.
	cat >"${FWBIN}/uname" <<'EOF'
#!/bin/sh
[ "$1" = -m ] && { echo aarch64; exit 0; }
exec /bin/uname "$@"
EOF
	chmod 755 "${FWBIN}/dbus" "${FWBIN}/cru" "${FWBIN}/nvram" "${FWBIN}/iptables" "${FWBIN}/conntrack" "${FWBIN}/iptables-restore" "${FWBIN}/uname"
}

rid() {
	printf 'r%011d' "$1"
}

# rpc <n> <target> <mode> [input]: one page request; prints the result.
rpc() {
	_r=$(rid "$1")
	[ $# -ge 4 ] && printf '%s' "$4" >"/tmp/upload/ratatoskr_rpc_${_r}.req"
	sh "${SCRIPT}" 4242 "rpc:${_r}:$2:$3:zh" >/dev/null 2>&1
	[ "$(cat /tmp/http_response 2>/dev/null)" = 4242 ] || fail "rpc $2: no http_response"
	_i=0
	while grep -q '"state":"running"' "/tmp/upload/ratatoskr_rpc_${_r}.json" 2>/dev/null && [ "${_i}" -lt 30 ]; do
		sleep 1
		_i=$((_i + 1))
	done
	[ ! -f "/tmp/upload/ratatoskr_rpc_${_r}.req" ] || fail "rpc $2 left its input behind"
	cat "/tmp/upload/ratatoskr_rpc_${_r}.json" 2>/dev/null
}

running() {
	"${CTL}" status --json 2>/dev/null | grep -q '"pid"'
}

unpack() {
	rm -rf /tmp/ratatoskr
	tar -xzf "$1" -C /tmp || fail "unpack $1"
}

firmware

# --- fresh install ------------------------------------------------------------
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "fresh install: ${out}"
echo "${out}" | grep -q '安装完成' || fail "fresh install message: ${out}"
for f in bin/ratatoskrctl bin/ratatoskrd scripts/ratatoskr_config.sh scripts/uninstall_ratatoskr.sh \
	init.d/S99ratatoskr.sh init.d/N99ratatoskr.sh webs/Module_ratatoskr.asp res/icon-ratatoskr.png ratatoskr/version; do
	[ -e "${KS}/${f}" ] || fail "missing ${KS}/${f}"
done
[ "$(find "${KS}/res" -name 'ratatoskr-app.*' | wc -l)" -eq 2 ] || fail "asset pair"
[ "$(dbus get softcenter_module_ratatoskr_install)" = 1 ] || fail "dbus install key"
[ "$(dbus get ratatoskr_enable)" = 0 ] || fail "fresh install must not enable"
running && fail "fresh install started the daemon"
ok "fresh install"

# --- page: enable, load, save ---------------------------------------------------
res=$(rpc 1 enable s)
echo "${res}" | grep -q '"enabled":true,"running":true' || fail "enable: ${res}"
cru l | grep -q ratatoskr_watchdog || fail "watchdog job"
ok "enable starts the daemon and the watchdog"

res=$(rpc 2 load s)
echo "${res}" | grep -q '"state":"done"' || fail "load: ${res}"
echo "${res}" | grep -q '"version":"' || fail "load version: ${res}"
ok "load"

res=$(rpc 3 save s '{"config":{"schema":2,"rules":[{"id":"t1","name":"Test","proto":"udp","local_port":41000}]},"clear":[]}')
echo "${res}" | grep -q '"saved":true' || fail "save: ${res}"
echo "${res}" | grep -q '"reloaded":true' || fail "save did not reload: ${res}"
[ "$(stat -c %a "${KS}/configs/ratatoskr/config.json")" = 600 ] || fail "config mode"
ok "save writes a 0600 config and reloads"

res=$(rpc 4 save s '{"config":{"schema":2,"rules":[{"id":"BAD","proto":"udp","local_port":0}]},"clear":[]}')
echo "${res}" | grep -q '"saved":false' || fail "invalid save: ${res}"
grep -q '"t1"' "${KS}/configs/ratatoskr/config.json" || fail "invalid save changed the file"
ok "invalid config is refused"

res=$(rpc 5 doctor a)
echo "${res}" | grep -q '"state":"done"' || fail "doctor: ${res}"
ok "async request"

res=$(rpc 6 'bad;target' s)
[ -z "${res}" ] || echo "${res}" | grep -q bridge_bad_request || fail "bad target: ${res}"
sh "${SCRIPT}" 4242 "rpc:short:load:s:zh" >/dev/null 2>&1
[ ! -f /tmp/upload/ratatoskr_rpc_short.json ] || fail "short rid answered"
ok "bridge rejects bad requests"

# --- hooks ----------------------------------------------------------------------
sh "${KS}/init.d/N99ratatoskr.sh" start_nat || fail "start_nat"
ok "start_nat"
"${CTL}" stop >/dev/null 2>&1
running && fail "stop"
sh "${SCRIPT}" watchdog
running || fail "watchdog did not restart the daemon"
ok "watchdog restarts the daemon"

# --- upgrade --------------------------------------------------------------------
stale="${KS}/res/ratatoskr-app.0123456789abcdef0123.js"
echo stale >"${stale}"
cfg_before=$(cat "${KS}/configs/ratatoskr/config.json")
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "upgrade: ${out}"
echo "${out}" | grep -q '升级完成' || fail "upgrade message: ${out}"
[ ! -e "${stale}" ] || fail "stale asset kept"
[ "$(cat "${KS}/configs/ratatoskr/config.json")" = "${cfg_before}" ] || fail "upgrade changed the config"
running || fail "daemon not running after upgrade"
ok "upgrade keeps the config, restarts the daemon, drops stale assets"

# --- failed upgrade rolls back --------------------------------------------------
unpack "${PKG}"
printf '#!/bin/sh\nexit 1\n' >/tmp/ratatoskr/scripts/ratatoskr_config.sh
sum_before=$(md5sum "${SCRIPT}" | cut -d' ' -f1)
if out=$(sh /tmp/ratatoskr/install.sh 2>&1); then
	fail "broken upgrade succeeded: ${out}"
fi
[ "$(md5sum "${SCRIPT}" | cut -d' ' -f1)" = "${sum_before}" ] || fail "rollback did not restore the script"
running || fail "rollback did not restart the old daemon"
[ "$(dbus get softcenter_module_ratatoskr_install)" = 1 ] || fail "rollback lost dbus"
[ ! -d /tmp/ratatoskr-run/install.lock ] || fail "lock left behind"
ok "failed upgrade restores the old files and daemon"

# --- schema 1 config: converted once, the old file kept -------------------------
CONF="${KS}/configs/ratatoskr"
V1='{"schema":1,"notify":{"channels":[],"update":true},"rules":[{"id":"t1","name":"Test","proto":"udp","local_port":41000,"notify":false,"actions":[]}]}'
converted() {
	[ "$(cat "${CONF}/config.v1.json")" = "${V1}" ] || fail "$1: config.v1.json"
	[ "$(stat -c %a "${CONF}/config.v1.json")" = 600 ] || fail "$1: config.v1.json mode"
	grep -q '"schema": 2' "${CONF}/config.json" || fail "$1: not converted"
	grep -q '"mode": "off"' "${CONF}/config.json" || fail "$1: alerts"
	grep -q '"update"' "${CONF}/config.json" && fail "$1: update switch kept"
}
"${CTL}" stop >/dev/null 2>&1
running && fail "stop"
echo "${V1}" >"${CONF}/config.json"
sh "${SCRIPT}" watchdog
running || fail "daemon not running after the conversion"
# The daemon converts before it opens its socket.
converted "daemon start"
ok "the daemon converts a schema 1 config at start and keeps it as config.v1.json"

"${CTL}" stop >/dev/null 2>&1
rm -f "${CONF}/config.v1.json"
echo "${V1}" >"${CONF}/config.json"
res=$(rpc 8 save s '{"config":{"schema":2,"rules":[{"id":"t1","name":"Test","proto":"udp","local_port":41000,"alerts":{"mode":"off"}}]},"clear":[]}')
echo "${res}" | grep -q '"saved":true' || fail "save over schema 1: ${res}"
converted "save"
sh "${SCRIPT}" watchdog
running || fail "watchdog did not restart the daemon"
ok "a save while the daemon is stopped keeps the schema 1 file too"

# --- disable and uninstall ------------------------------------------------------
res=$(rpc 7 disable s)
echo "${res}" | grep -q '"enabled":false,"running":false' || fail "disable: ${res}"
cru l | grep -q ratatoskr_watchdog && fail "watchdog kept"
ok "disable"

out=$(sh "${KS}/scripts/uninstall_ratatoskr.sh" 2>&1) || fail "uninstall: ${out}"
left=$(find "${KS}" -name '*ratatoskr*' | grep -v "^${KS}/configs/ratatoskr")
[ -z "${left}" ] || fail "left behind: ${left}"
[ -z "$(dbus list ratatoskr_)$(dbus list softcenter_module_ratatoskr_)" ] || fail "dbus keys left"
[ -f "${KS}/configs/ratatoskr/config.json" ] || fail "uninstall removed the config"
ok "uninstall removes everything but the config"

cfg_before=$(cat "${KS}/configs/ratatoskr/config.json")
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "reinstall: ${out}"
echo "${out}" | grep -q '已读取保留的配置' || fail "reinstall message: ${out}"
[ "$(cat "${KS}/configs/ratatoskr/config.json")" = "${cfg_before}" ] || fail "reinstall changed the config"
[ "$(dbus get ratatoskr_enable)" = 0 ] || fail "reinstall must not enable"
running && fail "reinstall started the daemon"
ok "reinstall reads the kept config and stays disabled"

say "all ${N} checks passed"
