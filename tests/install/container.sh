#!/bin/sh
# Runs inside the BusyBox 1.25 image (tests/install/run.sh copies it to
# /check). It fakes the firmware's dbus, cru, nvram, iptables and base.sh,
# then does what the software center and the page do: install, enable,
# save, start_nat, watchdog, upgrade, failed upgrades that must roll back,
# disable and uninstall, with faults injected along the way.
#
#   container.sh <package.tar.gz>
set -u

PKG="$1"
FW=/opt/fw
NAT="${FW}/nat"
KS=/koolshare
RUN=/tmp/ratatoskr-run
SCRIPT="${KS}/scripts/ratatoskr_config.sh"
CTL="${KS}/bin/ratatoskrctl"
CONF="${KS}/configs/ratatoskr"
# ratatoskrctl gives its children a fixed PATH (/koolshare/bin:/usr/sbin:…),
# so the fake firmware commands live in /usr/sbin.
FWBIN=/usr/sbin
N=0
CALLS=0

say() { echo "container: $*"; }
fail() {
	echo "container: FAIL: $*"
	for f in "${RUN}/ratatoskrd.err" "${RUN}/ratatoskr.log"; do
		[ -f "$f" ] && {
			echo "--- $f"
			tail -n 20 "$f"
		}
	done
	exit 1
}
ok() {
	N=$((N + 1))
	say "ok ${N} - $*"
}

firmware() {
	mkdir -p "${FWBIN}" "${FW}/dbus" "${NAT}" "${KS}/scripts" "${KS}/bin" "${KS}/init.d" "${KS}/res" "${KS}/webs" /tmp/upload
	cat >"${KS}/scripts/base.sh" <<'EOF'
alias echo_date='echo [fw]:'
http_response() { echo "$1" >>/tmp/http_response; }
EOF
	# Faults: `set` of the key in dbus.fail fails once; `get` of the key in
	# dbus.getfail fails once; `remove` of the key in dbus.removefail fails
	# and keeps it; `list` fails while dbus.listfail exists. A `set` of the
	# key in dbus.hook runs dbus.hook.sh once first.
	cat >"${FWBIN}/dbus" <<'EOF'
#!/bin/sh
D=/opt/fw/dbus
F=/opt/fw
once() {
	[ "$(cat "$F/$1" 2>/dev/null)" = "$2" ] || return 1
	rm -f "$F/$1"
}
case "$1" in
get)
	once dbus.getfail "$2" && exit 1
	[ -f "$D/$2" ] && cat "$D/$2" && echo
	;;
set)
	if once dbus.hook "${2%%=*}"; then
		sh "$F/dbus.hook.sh"
		rm -f "$F/dbus.hook.sh"
	fi
	once dbus.fail "${2%%=*}" && exit 1
	printf '%s' "${2#*=}" >"$D/${2%%=*}"
	;;
remove)
	[ "$(cat "$F/dbus.removefail" 2>/dev/null)" = "$2" ] && exit 1
	rm -f "$D/$2"
	;;
list)
	[ -f "$F/dbus.listfail" ] && exit 1
	for f in "$D/$2"*; do [ -f "$f" ] && echo "${f##*/}=$(cat "$f")"; done
	;;
esac
exit 0
EOF
	# Faults: cru.fail.<a|d|l> makes that operation fail once (a `d` that
	# fails keeps the job); cru.hook.a runs once before an add.
	cat >"${FWBIN}/cru" <<'EOF'
#!/bin/sh
C=/opt/fw/cron
F=/opt/fw
touch "$C"
if [ "$1" = l ] && [ -f "$F/cru.fail.second" ]; then
	mv "$F/cru.fail.second" "$F/cru.fail.l"
	cat "$C"
	exit 0
fi
if [ -f "$F/cru.fail.$1" ]; then
	rm -f "$F/cru.fail.$1"
	exit 1
fi
if [ "$1" = a ] && [ -f "$F/cru.hook.a" ]; then
	mv "$F/cru.hook.a" "$F/cru.hook.run"
	sh "$F/cru.hook.run"
	rm -f "$F/cru.hook.run"
fi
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
	# The nat table lives in /opt/fw/nat, one file per chain. Flags:
	# iptables.readfail (listing fails), iptables.xfail (-X fails).
	cat >"${FWBIN}/iptables" <<'EOF'
#!/bin/sh
S=/opt/fw/nat
echo "iptables $*" >>/opt/fw/iptables.log
table=filter
if [ "$1" = -t ]; then
	table=$2
	shift 2
fi
op=$1
chain=${2:-}
shift
[ $# -gt 0 ] && shift
if [ "${table}" != nat ]; then
	[ "${op}" = -S ] && echo "-P ${chain} ACCEPT"
	exit 0
fi
case "${op}" in
-S)
	if [ -f /opt/fw/iptables.readfail ]; then
		echo "iptables v1.4.15: can't initialize iptables table \`nat': Permission denied" >&2
		exit 4
	fi
	case "${chain}" in
	PREROUTING | POSTROUTING | OUTPUT | INPUT)
		echo "-P ${chain} ACCEPT"
		cat "$S/${chain}" 2>/dev/null
		exit 0
		;;
	esac
	if [ ! -f "$S/${chain}" ]; then
		echo "iptables: No chain/target/match by that name." >&2
		exit 1
	fi
	echo "-N ${chain}"
	cat "$S/${chain}"
	;;
-D)
	line="-A ${chain} $*"
	if ! grep -qxF -- "${line}" "$S/${chain}" 2>/dev/null; then
		echo "iptables: Bad rule (does a matching rule exist in that chain?)." >&2
		exit 1
	fi
	awk -v l="${line}" '!d && $0 == l { d = 1; next } { print }' "$S/${chain}" >"$S/.del" && mv "$S/.del" "$S/${chain}"
	;;
-F) [ -f "$S/${chain}" ] && : >"$S/${chain}" ;;
-X)
	if [ -f /opt/fw/iptables.xfail ]; then
		echo "iptables: Too many links." >&2
		exit 1
	fi
	[ -f "$S/${chain}" ] && rm -f "$S/${chain}"
	;;
esac
EOF
	# Applies the whole input or nothing, like the real one.
	cat >"${FWBIN}/iptables-restore" <<'EOF'
#!/bin/sh
S=/opt/fw/nat
set -f
work=$(mktemp -d) || exit 1
cp -a "$S/." "${work}/"
cat >"${work}/.in"
cat "${work}/.in" >>/opt/fw/iptables.log
bad() {
	echo "iptables-restore: line $1 failed" >&2
	rm -rf "${work}"
	exit 1
}
n=0
while IFS= read -r l; do
	n=$((n + 1))
	# shellcheck disable=SC2086
	set -- ${l}
	case "${l}" in
	'*nat' | COMMIT | '') ;;
	:*)
		c=${1#:}
		: >"${work}/${c}"
		;;
	'-A '*) echo "${l}" >>"${work}/$2" ;;
	'-D '*)
		t="-A ${l#-D }"
		grep -qxF -- "${t}" "${work}/$2" 2>/dev/null || bad "${n}"
		awk -v l="${t}" '!d && $0 == l { d = 1; next } { print }' "${work}/$2" >"${work}/.del" && mv "${work}/.del" "${work}/$2"
		;;
	'-I '*)
		c=$2
		shift 3
		{
			echo "-A ${c} $*"
			cat "${work}/${c}"
		} >"${work}/.ins" && mv "${work}/.ins" "${work}/${c}"
		;;
	*) bad "${n}" ;;
	esac
done <"${work}/.in"
rm -f "${work}/.in"
rm -rf "$S" && mv "${work}" "$S"
EOF
	printf '#!/bin/sh\necho "0 flow entries have been deleted." >&2\nexit 0\n' >"${FWBIN}/conntrack"
	# Ends the running install.sh the way a signal from outside would.
	cat >"${FW}/kill-installer" <<'EOF'
#!/bin/sh
kill -TERM "$(sed -n 's/^pid=//p' /tmp/ratatoskr-run/install.lock/owner)"
EOF
	# The image's BusyBox is amd64 (Docker Hub has no arm64 1.25); the
	# router and the package are aarch64.
	cat >"${FWBIN}/uname" <<'EOF'
#!/bin/sh
[ "$1" = -m ] && { echo aarch64; exit 0; }
exec /bin/uname "$@"
EOF
	chmod 755 "${FW}/kill-installer" "${FWBIN}/dbus" "${FWBIN}/cru" "${FWBIN}/nvram" "${FWBIN}/iptables" "${FWBIN}/conntrack" "${FWBIN}/iptables-restore" "${FWBIN}/uname"
	: >"${NAT}/PREROUTING"
}

# rpc <target> <mode> [input]: one page request with a new rid and a new
# request ID; prints the result. The software center's http_response must
# run exactly once, with this request's ID.
rpc() {
	CALLS=$((CALLS + 1))
	_r=$(printf 'r%011d' "${CALLS}")
	_id="42${CALLS}"
	rm -f /tmp/http_response
	[ $# -ge 3 ] && printf '%s' "$3" >"/tmp/upload/ratatoskr_rpc_${_r}.req"
	sh "${SCRIPT}" "${_id}" "rpc:${_r}:$1:$2:zh" >/dev/null 2>&1
	[ "$(cat /tmp/http_response 2>/dev/null)" = "${_id}" ] || fail "rpc $1: http_response was not called once with ${_id}: $(cat /tmp/http_response 2>/dev/null)"
	_i=0
	while grep -q '"state":"running"' "/tmp/upload/ratatoskr_rpc_${_r}.json" 2>/dev/null && [ "${_i}" -lt 30 ]; do
		sleep 1
		_i=$((_i + 1))
	done
	[ ! -e "/tmp/upload/ratatoskr_rpc_${_r}.req" ] || fail "rpc $1 left its input behind"
	[ ! -e "${RUN}/rpc_${_r}.in" ] || fail "rpc $1 left its moved input behind"
	cat "/tmp/upload/ratatoskr_rpc_${_r}.json" 2>/dev/null
}

running() {
	"${CTL}" ping >/dev/null 2>&1 || "${CTL}" status --json 2>/dev/null | grep -q '"pid"'
}

# save <config JSON>: a page save over the version the page loaded.
save() {
	_v=$(rpc load s | sed -n 's/.*"config_version":"\([^"]*\)".*/\1/p')
	rpc save s "{\"config\":$1,\"clear\":[],\"base_version\":\"${_v}\"}"
}

# The start time of PID $1, for owner files.
started() {
	sed 's/.*) //' "/proc/$1/stat" | cut -d' ' -f20
}

# "<pid> <boot id>" of the running daemon.
ident() {
	"${CTL}" ping --json 2>/dev/null | sed -n 's/.*"boot_id":"\([0-9a-f]*\)".*"pid":\([0-9]*\).*/\2 \1/p'
}

unpack() {
	rm -rf /tmp/ratatoskr
	tar -xzf "$1" -C /tmp || fail "unpack $1"
}

no_leftovers() {
	[ ! -d "${RUN}/install.lock" ] || fail "$1: lock left behind"
	[ ! -d "${RUN}/lifecycle.lock" ] || fail "$1: lifecycle lock left behind"
	[ -z "$(find "${RUN}" -maxdepth 1 -name 'install.[0-9]*' 2>/dev/null)" ] || fail "$1: backup left behind"
}

firmware

# --- fresh install ------------------------------------------------------------
unpack "${PKG}"
touch "${FW}/cru.fail.a"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "missing cleanup reported success"
echo "${out}" | grep -q '清理任务.*注册失败' || fail "missing cleanup: ${out}"
cru l | grep -q ratatoskr_prune && fail "prune unexpectedly installed"
running && fail "daemon after degraded install"
for hook in start prune; do
	cru d ratatoskr_prune
	sh "${SCRIPT}" "${hook}" || fail "retry prune via ${hook}"
	cru l | grep -q ratatoskr_prune || fail "missing prune after ${hook}"
	running && fail "daemon after disabled ${hook}"
done
sh "${KS}/scripts/uninstall_ratatoskr.sh" || fail "cleanup of disabled install"
ok "fresh install reports a missing prune job, disabled start and maintenance repair it"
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
no_leftovers "fresh install"
ok "fresh install"

# --- page: enable, load, save ---------------------------------------------------
res=$(rpc enable s)
echo "${res}" | grep -q '"enabled":true,"running":true,"daemon":"running","watchdog":true,"ok":true' || fail "enable: ${res}"
cru l | grep -q ratatoskr_watchdog || fail "watchdog job"
ok "enable starts the daemon and the watchdog"

res=$(rpc load s)
echo "${res}" | grep -q '"state":"done"' || fail "load: ${res}"
echo "${res}" | grep -q '"version":"' || fail "load version: ${res}"
ok "load"

res=$(rpc save s '{"config":{"schema":2,"rules":[{"id":"t1","name":"Test","proto":"udp","local_port":41000}]},"clear":[]}')
echo "${res}" | grep -q '"code":"version_required"' || fail "save without base_version: ${res}"
res=$(rpc save s '{"config":{"schema":2,"rules":[]},"clear":[],"base_version":"1-0000000000000000"}')
echo "${res}" | grep -q '"code":"config_conflict"' || fail "save over another version: ${res}"
res=$(save '{"schema":2,"rules":[{"id":"t1","name":"Test","proto":"udp","local_port":41000}]}')
echo "${res}" | grep -q '"saved":true' || fail "save: ${res}"
echo "${res}" | grep -q '"reloaded":true' || fail "save did not reload: ${res}"
[ "$(stat -c %a "${CONF}/config.json")" = 600 ] || fail "config mode"
ok "save needs the loaded version, writes a 0600 config and reloads"

res=$(save '{"schema":2,"rules":[{"id":"BAD","proto":"udp","local_port":0}]}')
echo "${res}" | grep -q '"saved":false' || fail "invalid save: ${res}"
grep -q '"t1"' "${CONF}/config.json" || fail "invalid save changed the file"
ok "invalid config is refused"

res=$(rpc doctor a)
echo "${res}" | grep -q '"state":"done"' || fail "doctor: ${res}"
ok "async request"

res=$(rpc 'bad;target' s)
echo "${res}" | grep -q bridge_bad_request || fail "bad target: ${res}"
rm -f /tmp/http_response
sh "${SCRIPT}" 4242 "rpc:short:load:s:zh" >/dev/null 2>&1
[ ! -f /tmp/upload/ratatoskr_rpc_short.json ] || fail "short rid answered"
[ "$(cat /tmp/http_response)" = 4242 ] || fail "short rid: http_response"
# A request file that is a symlink is not followed.
CALLS=$((CALLS + 1))
r=$(printf 'r%011d' "${CALLS}")
ln -s /etc/passwd "/tmp/upload/ratatoskr_rpc_${r}.req"
rm -f /tmp/http_response
sh "${SCRIPT}" 77 "rpc:${r}:load:s:zh" >/dev/null 2>&1
grep -q bridge_bad_request "/tmp/upload/ratatoskr_rpc_${r}.json" || fail "symlink input: $(cat "/tmp/upload/ratatoskr_rpc_${r}.json")"
[ ! -e "/tmp/upload/ratatoskr_rpc_${r}.req" ] || fail "symlink input kept"
# An old result for the same rid never passes for the new one.
CALLS=$((CALLS + 1))
r=$(printf 'r%011d' "${CALLS}")
echo '{"v":1,"rid":"old","state":"done","data":{"stale":true}}' >"/tmp/upload/ratatoskr_rpc_${r}.json"
echo junk >"/tmp/upload/ratatoskr_rpc_${r}.json.tmp"
rm -f /tmp/http_response
sh "${SCRIPT}" 78 "rpc:${r}:load:s:zh" >/dev/null 2>&1
grep -q '"stale"' "/tmp/upload/ratatoskr_rpc_${r}.json" && fail "stale result kept"
grep -q "\"rid\":\"${r}\"" "/tmp/upload/ratatoskr_rpc_${r}.json" || fail "fresh result: $(cat "/tmp/upload/ratatoskr_rpc_${r}.json")"
[ ! -e "/tmp/upload/ratatoskr_rpc_${r}.json.tmp" ] || fail "stale .tmp kept"
# Inputs a page left behind go after a few minutes, with the next request
# or the watchdog, whichever comes first; other names stay.
touch -d "2020-01-01 00:00:00" /tmp/upload/ratatoskr_rpc_r99999999999.req "${RUN}/rpc_r99999999998.in"
rpc load s >/dev/null
[ ! -e /tmp/upload/ratatoskr_rpc_r99999999999.req ] || fail "orphan request kept"
[ ! -e "${RUN}/rpc_r99999999998.in" ] || fail "orphan input kept"
touch -d "2020-01-01 00:00:00" /tmp/upload/ratatoskr_rpc_r99999999997.req /tmp/upload/ratatoskr_rpc_x.req
sh "${SCRIPT}" watchdog
[ ! -e /tmp/upload/ratatoskr_rpc_r99999999997.req ] || fail "the watchdog kept an orphan request"
[ -e /tmp/upload/ratatoskr_rpc_x.req ] || fail "the watchdog removed a file of another name"
rm -f /tmp/upload/ratatoskr_rpc_x.req
ok "bridge rejects bad requests; stale files go with the next request or the watchdog"

# --- fixed DNAT and start_nat ------------------------------------------------------
FIXED='{"schema":2,"rules":[{"id":"t1","name":"Test","enabled":true,"proto":"udp","local_port":41000,"dnat":{"mode":"fixed","host":"192.168.77.8","port":8080}}]}'
FWD='-A RATATOSKR_DNAT -i eth0 -p udp -m udp --dport 41000 -j DNAT --to-destination 192.168.77.8:8080'
JUMP='-A PREROUTING -i eth0 -j RATATOSKR_DNAT'
res=$(save "${FIXED}")
echo "${res}" | grep -q '"reloaded":true' || fail "save fixed: ${res}"
grep -qxF -- "${FWD}" "${NAT}/RATATOSKR_DNAT" 2>/dev/null || fail "fixed forward: $(cat "${NAT}/RATATOSKR_DNAT" 2>&1)"
[ "$(grep -cxF -- "${JUMP}" "${NAT}/PREROUTING")" = 1 ] || fail "jump: $(cat "${NAT}/PREROUTING")"
ok "an enabled fixed rule writes its forward and one jump"

before=$(ident)
[ -n "${before}" ] || fail "no daemon identity"
# A firewall rebuild drops the plugin's chain and jumps.
rm -f "${NAT}/RATATOSKR_DNAT"
: >"${NAT}/PREROUTING"
sh "${KS}/init.d/N99ratatoskr.sh" start_nat || fail "start_nat after a rebuild"
grep -qxF -- "${FWD}" "${NAT}/RATATOSKR_DNAT" 2>/dev/null || fail "start_nat: forward not back"
[ "$(grep -cxF -- "${JUMP}" "${NAT}/PREROUTING")" = 1 ] || fail "start_nat: jumps: $(cat "${NAT}/PREROUTING")"
table=$(cat "${NAT}/PREROUTING" "${NAT}/RATATOSKR_DNAT")
sh "${KS}/init.d/N99ratatoskr.sh" start_nat || fail "second start_nat"
[ "$(cat "${NAT}/PREROUTING" "${NAT}/RATATOSKR_DNAT")" = "${table}" ] || fail "second start_nat changed the table"
[ "$(ident)" = "${before}" ] || fail "start_nat restarted the daemon: ${before} -> $(ident)"
ok "start_nat restores the chain and one jump per WAN, twice the same, daemon kept"

touch "${FW}/iptables.readfail"
if sh "${KS}/init.d/N99ratatoskr.sh" start_nat; then
	rm -f "${FW}/iptables.readfail"
	fail "start_nat succeeded without a readable table"
fi
rm -f "${FW}/iptables.readfail"
ok "start_nat fails when the table cannot be read back"

# --- watchdog -------------------------------------------------------------------------
"${CTL}" stop >/dev/null 2>&1
running && fail "stop"
sh "${SCRIPT}" watchdog
running || fail "watchdog did not restart the daemon"
ok "watchdog restarts the daemon"

echo ratatoskr_enable >"${FW}/dbus.getfail"
sh "${SCRIPT}" watchdog
rm -f "${FW}/dbus.getfail"
cru l | grep -q ratatoskr_watchdog || fail "a dbus read error removed the watchdog"
ok "the watchdog decides nothing on a dbus read error"

# --- a daemon that answers busy, starting or refused is never ended -------------------
# ping says what /opt/fw/ping.reply says, with exit /opt/fw/ping.rc; the
# rest goes to the real program. The running daemon's program is then
# "(deleted)", which still counts as ours: ending it would be possible.
REAL=/tmp/real-ctl
cp "${CTL}" "${REAL}"
real_ident() {
	"${REAL}" ping --json 2>/dev/null | sed -n 's/.*"boot_id":"\([0-9a-f]*\)".*"pid":\([0-9]*\).*/\2 \1/p'
}
before=$(real_ident)
[ -n "${before}" ] || fail "no daemon before the ping faults"
cat >/tmp/ctl-wrap <<EOF
#!/bin/sh
if [ "\$1" = ping ]; then
	cat ${FW}/ping.reply
	exit "\$(cat ${FW}/ping.rc)"
fi
exec ${REAL} "\$@"
EOF
chmod 755 /tmp/ctl-wrap
mv -f /tmp/ctl-wrap "${CTL}"
for c in '5 {"running":true,"code":"busy"}' '4 {"running":false,"phase":"stopping"}' \
	'1 {"running":null,"code":"permission","error":"x"}' '1 {"running":null,"code":"protocol"}'; do
	echo "${c%% *}" >"${FW}/ping.rc"
	echo "${c#* }" >"${FW}/ping.reply"
	sh "${SCRIPT}" watchdog
	[ "$(real_ident)" = "${before}" ] || fail "the watchdog ended a daemon that answered ${c}"
done
sh "${SCRIPT}" start && fail "start reported a daemon that refuses the check as started"
[ "$(real_ident)" = "${before}" ] || fail "start ended a daemon that refused the check"
ok "busy, starting, stopping and refused daemons are left alone"

# No answer at all for 8 seconds: a hung daemon, confirmed as ours, ends.
# Under qemu-user (an x86 CI host) /proc/<pid>/exe names the emulator, so
# the daemon cannot be confirmed and the watchdog must leave it alone.
echo 1 >"${FW}/ping.rc"
echo '{"running":null,"code":"timeout"}' >"${FW}/ping.reply"
pid=${before%% *}
# shellcheck disable=SC2012
exe=$(ls -l "/proc/${pid}/exe" 2>/dev/null | sed 's/.* -> //')
sh "${SCRIPT}" watchdog
case "${exe}" in
"${CTL}" | "${CTL} (deleted)")
	"${REAL}" ping >/dev/null 2>&1
	[ $? -eq 3 ] || fail "a daemon that never answers was not ended"
	;;
*)
	[ "$(real_ident)" = "${before}" ] || fail "the watchdog ended a daemon it could not confirm (${exe})"
	say "note - the daemon runs as ${exe}: emulated, so it must be left alone"
	kill "${pid}"
	i=0
	until
		"${REAL}" ping >/dev/null 2>&1
		[ $? -eq 3 ]
	do
		[ "${i}" -lt 15 ] || fail "the daemon did not stop on TERM"
		sleep 1
		i=$((i + 1))
	done
	;;
esac
cp "${REAL}" "${CTL}.new" && mv -f "${CTL}.new" "${CTL}"
rm -f "${FW}/ping.rc" "${FW}/ping.reply" "${REAL}"
sh "${SCRIPT}" watchdog
running || fail "watchdog after the ping faults"
ok "only a daemon that does not answer is ended"

# --- maintenance --------------------------------------------------------------------
LOCKD="${RUN}/install.lock"
sh -c 'sleep 60; :' install-holder &
holder=$!
sleep 1
mkdir "${LOCKD}"
printf 'pid=%s\nkind=install\nstarted=0\nstart_time=%s\nstage=files\ntoken=x\nbackup=\n' \
	"${holder}" "$(sed 's/.*) //' "/proc/${holder}/stat" | cut -d' ' -f20)" >"${LOCKD}/owner"
res=$(save "${FIXED}")
echo "${res}" | grep -q bridge_maintenance || fail "save during an install: ${res}"
res=$(rpc load s)
echo "${res}" | grep -q '"state":"done"' || fail "load during an install: ${res}"
sh "${KS}/init.d/N99ratatoskr.sh" start_nat || fail "start_nat during an install"
[ -f "${LOCKD}/start_nat" ] || fail "start_nat not left to the installer"
sh "${SCRIPT}" stop 2>/dev/null && fail "stop ran during an install"
running || fail "stop during an install stopped the daemon"
kill "${holder}"
wait "${holder}" 2>/dev/null
res=$(rpc fw_apply s)
echo "${res}" | grep -q '"state":"done"' || fail "a dead installer's lock still blocks: ${res}"
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "install over a stale lock: ${out}"
no_leftovers "stale lock"
[ -z "$(find "${RUN}" -maxdepth 1 -name 'stale.*')" ] || fail "stale lock kept"
running || fail "daemon after the takeover"
ok "an install or uninstall in progress blocks changes; a dead one's lock is taken over"

# --- lifecycle steps take turns ------------------------------------------------------
# A step holds the lifecycle lock; a watchdog, a start_nat and a disable
# arrive. Whatever order they get it in, the plugin ends up disabled.
LIFED="${RUN}/lifecycle.lock"
sh -c 'sleep 60; :' life-holder &
holder=$!
sleep 1
mkdir "${LIFED}"
printf 'pid=%s\nstart_time=%s\ntoken=x\n' "${holder}" "$(started "${holder}")" >"${LIFED}/owner"
CALLS=$((CALLS + 1))
r=$(printf 'r%011d' "${CALLS}")
sh "${SCRIPT}" watchdog &
w1=$!
sh "${KS}/init.d/N99ratatoskr.sh" start_nat &
w2=$!
sleep 1
sh "${SCRIPT}" 81 "rpc:${r}:disable:s:zh" >/dev/null 2>&1 &
w3=$!
sleep 2
[ "$(dbus get ratatoskr_enable)" = 1 ] || fail "disable ran past the lifecycle lock"
kill "${holder}"
wait "${holder}" 2>/dev/null
wait "${w1}" "${w2}" "${w3}"
grep -q '"enabled":false,"running":false,"daemon":"stopped","watchdog":false,"fw_cleared":true,"ok":true' "/tmp/upload/ratatoskr_rpc_${r}.json" ||
	fail "disable after the wait: $(cat "/tmp/upload/ratatoskr_rpc_${r}.json")"
running && fail "a delayed step started the daemon again after disable"
[ ! -e "${NAT}/RATATOSKR_DNAT" ] || fail "a delayed start_nat put the forward back after disable"
cru l | grep -q ratatoskr_watchdog && fail "the watchdog came back after disable"
[ ! -d "${LIFED}" ] || fail "lifecycle lock left behind"
res=$(rpc enable s)
echo "${res}" | grep -q '"ok":true' || fail "enable after the race: ${res}"
ok "watchdog, start_nat and disable take turns; a disable stays disabled"

# --- disable reports what it could not do -------------------------------------------
touch "${FW}/iptables.xfail"
res=$(rpc disable s)
rm -f "${FW}/iptables.xfail"
echo "${res}" | grep -q '"enabled":false,"running":false,"daemon":"stopped","watchdog":false,"fw_cleared":false,"ok":false,"code":"fw_clear_failed"' ||
	fail "disable with a stuck chain: ${res}"
res=$(rpc enable s)
echo "${res}" | grep -q '"ok":true' || fail "enable again: ${res}"
grep -qxF -- "${FWD}" "${NAT}/RATATOSKR_DNAT" || fail "forward after enable"
ok "disable says when the DNAT chain stayed"

for query in l second; do
	for action in disable enable; do
		touch "${FW}/cru.fail.${query}"
		res=$(rpc "${action}" s)
		echo "${res}" | grep -q '"ok":false,"code":"watchdog_failed"' || fail "${action} ${query}: ${res}"
		wd=false
		cru l | grep -q '#ratatoskr_watchdog#' && wd=true
		[ "${query}" != second ] || wd=null
		echo "${res}" | grep -q "\"watchdog\":${wd}" || fail "${action} ${query} watchdog: ${res}"
	done
done
ok "enable and disable report both watchdog read failures, including an unknown final state"

# A cru that cannot remove or list the watchdog is no removed watchdog.
for op in d l; do
	touch "${FW}/cru.fail.${op}"
	res=$(rpc disable s)
	[ ! -e "${FW}/cru.fail.${op}" ] || fail "disable did not reach cru ${op}"
	echo "${res}" | grep -q '"ok":false,"code":"watchdog_failed"' || fail "disable with a failing cru ${op}: ${res}"
	res=$(rpc enable s)
	echo "${res}" | grep -q '"ok":true' || fail "enable after a failing cru ${op}: ${res}"
done
ok "disable says when cru cannot remove or list the watchdog"

# --- upgrade --------------------------------------------------------------------
stale="${KS}/res/ratatoskr-app.0123456789abcdef0123.js"
echo stale >"${stale}"
cfg_before=$(cat "${CONF}/config.json")
old=$(ident)
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "upgrade: ${out}"
echo "${out}" | grep -q '升级完成' || fail "upgrade message: ${out}"
[ ! -e "${stale}" ] || fail "stale asset kept"
[ "$(cat "${CONF}/config.json")" = "${cfg_before}" ] || fail "upgrade changed the config"
running || fail "daemon not running after upgrade"
[ "$(ident)" != "${old}" ] || fail "upgrade kept the old daemon"
no_leftovers "upgrade"
ok "upgrade keeps the config, starts a new daemon, drops stale assets"

# --- failed upgrade rolls back --------------------------------------------------
echo '# local' >>"${SCRIPT}"
sum_before=$(md5sum "${SCRIPT}" | cut -d' ' -f1)
# A key that exists with an empty value stays a key with an empty value.
dbus set softcenter_module_ratatoskr_description=
unpack "${PKG}"
echo softcenter_module_ratatoskr_version >"${FW}/dbus.fail"
if out=$(sh /tmp/ratatoskr/install.sh 2>&1); then
	fail "upgrade with a dbus failure succeeded: ${out}"
fi
rm -f "${FW}/dbus.fail"
[ "$(md5sum "${SCRIPT}" | cut -d' ' -f1)" = "${sum_before}" ] || fail "rollback did not restore the script"
running || fail "rollback did not restart the old daemon: ${out}"
[ "$(dbus get softcenter_module_ratatoskr_install)" = 1 ] || fail "rollback lost dbus"
dbus list softcenter_module_ratatoskr_description | grep -qx 'softcenter_module_ratatoskr_description=' ||
	fail "rollback lost a key with an empty value: $(dbus list softcenter_module_ratatoskr_description)"
no_leftovers "failed upgrade"
ok "failed upgrade restores the old files, the daemon and an empty dbus value"

mv "${FWBIN}/iptables-restore" /tmp/iptables-restore
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "install without iptables-restore: ${out}"
mv /tmp/iptables-restore "${FWBIN}/iptables-restore"
echo "${out}" | grep -q '缺少必需命令 iptables-restore' || fail "missing tool message: ${out}"
[ "$(md5sum "${SCRIPT}" | cut -d' ' -f1)" = "${sum_before}" ] || fail "a refused install changed the script"
running || fail "a refused install stopped the daemon"
no_leftovers "missing tool"
ok "an install without iptables-restore changes nothing"

# mv fails for the page: the files that went in come out again.
cat >"${FWBIN}/mv" <<'EOF'
#!/bin/sh
for last; do :; done
case "${last}" in
*/webs/Module_ratatoskr.asp)
	echo "mv: can't rename: Input/output error" >&2
	exit 1
	;;
esac
exec /bin/mv "$@"
EOF
chmod 755 "${FWBIN}/mv"
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "upgrade with a failing mv: ${out}"
rm -f "${FWBIN}/mv"
[ "$(md5sum "${SCRIPT}" | cut -d' ' -f1)" = "${sum_before}" ] || fail "mv rollback did not restore the script"
running || fail "mv rollback did not restart the old daemon: ${out}"
no_leftovers "failed mv"
ok "an upgrade whose mv fails rolls back"

echo ratatoskr_enable >"${FW}/dbus.getfail"
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "upgrade with a dbus read error: ${out}"
rm -f "${FW}/dbus.getfail"
[ "$(dbus get ratatoskr_enable)" = 1 ] || fail "a dbus read error changed ratatoskr_enable"
[ "$(md5sum "${SCRIPT}" | cut -d' ' -f1)" = "${sum_before}" ] || fail "a dbus read error changed the script"
running || fail "a dbus read error stopped the daemon"
no_leftovers "dbus read error"
ok "a dbus read error stops the upgrade before anything changes"

# --- schema 1 upgrade: the new daemon converts, then fails -------------------------
V1='{"schema":1,"notify":{"channels":[],"update":true},"rules":[{"id":"t1","name":"Test","proto":"udp","local_port":41000,"notify":false,"actions":[]}]}'
# The old version: a daemon that knows schema 1, without ping.
cat >/tmp/old-ctl <<'EOF'
#!/bin/sh
R=/tmp/ratatoskr-run
if [ "${0##*/}" = ratatoskrd ]; then
	echo $$ >"$R/ratatoskrd.pid"
	trap 'rm -f "$R/ratatoskrd.pid"; exit 0' TERM
	while :; do sleep 1; done
fi
# A zombie is gone: PID 1 here is this test, which does not reap at once.
alive() {
	p=$(cat "$R/ratatoskrd.pid" 2>/dev/null) && [ -n "$p" ] || return 1
	s=$(sed 's/.*) //' "/proc/$p/stat" 2>/dev/null | cut -d' ' -f1)
	[ -n "$s" ] && [ "$s" != Z ]
}
case "$1" in
version) echo "ratatoskrctl 0.0.1 (old)" ;;
status) if alive; then echo "{\"pid\":$(cat "$R/ratatoskrd.pid")}"; else echo '{"running":false}'; fi ;;
stop)
	alive && kill "$(cat "$R/ratatoskrd.pid")"
	i=0
	while alive && [ "$i" -lt 20 ]; do sleep 1; i=$((i + 1)); done
	! alive
	;;
fw-apply | fw-clear) exit 0 ;;
*) echo "未知命令：$1" >&2; exit 1 ;;
esac
EOF
"${CTL}" stop >/dev/null 2>&1
cp /tmp/old-ctl "${CTL}"
chmod 755 "${CTL}"
old_sum=$(md5sum "${CTL}" | cut -d' ' -f1)
rm -f "${CONF}"/config.v1*.json
echo "${V1}" >"${CONF}/config.json"
chmod 600 "${CONF}/config.json"
cp "${CONF}/config.json" /tmp/v1-before.json
echo older >"${CONF}/config.v1.1700000000.json"
chmod 600 "${CONF}/config.v1.1700000000.json"
sh "${SCRIPT}" start
running || fail "old daemon did not start"
# The new daemon converts the config, then cannot bind its socket.
rm -f "${RUN}/ctl.sock" "${RUN}/ratatoskrd.err"
mkdir "${RUN}/ctl.sock"
unpack "${PKG}"
if out=$(sh /tmp/ratatoskr/install.sh 2>&1); then
	fail "upgrade with a failing daemon succeeded: ${out}"
fi
grep -q '控制套接字' "${RUN}/ratatoskrd.err" || fail "the new daemon did not get to its socket: $(cat "${RUN}/ratatoskrd.err")"
cmp -s "${CONF}/config.json" /tmp/v1-before.json || fail "config not restored byte for byte: $(cat "${CONF}/config.json")"
[ "$(stat -c %a "${CONF}/config.json")" = 600 ] || fail "restored config mode"
[ ! -e "${CONF}/config.v1.json" ] || fail "the attempt's schema 1 backup kept"
[ "$(cat "${CONF}/config.v1.1700000000.json")" = older ] || fail "an older backup was touched"
[ "$(md5sum "${CTL}" | cut -d' ' -f1)" = "${old_sum}" ] || fail "old binary not restored"
"${CTL}" status --json | grep -q '"pid"' || fail "old daemon not running again: ${out}"
no_leftovers "schema 1 rollback"
ok "a new daemon that converts and fails leaves the exact old config, binary and daemon"

rmdir "${RUN}/ctl.sock"
"${CTL}" stop >/dev/null 2>&1
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "install after the rollback: ${out}"
running || fail "daemon after the install"
ok "the next install converts and starts"

# --- schema 1 config: converted once, the old file kept -------------------------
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
res=$(save '{"schema":2,"rules":[{"id":"t1","name":"Test","proto":"udp","local_port":41000,"alerts":{"mode":"off"}}]}')
echo "${res}" | grep -q '"saved":true' || fail "save over schema 1: ${res}"
converted "save"
sh "${SCRIPT}" watchdog
running || fail "watchdog did not restart the daemon"
ok "a save while the daemon is stopped keeps the schema 1 file too"

# --- a write during an upgrade, a rollback that cannot finish --------------------------
# Once files and the daemon are stopped, an old bridge (it knows no
# install lock) writes the config; the new daemon then cannot start, and
# the old one cannot either.
cfg_old=$(cat "${CONF}/config.json")
INJECTED='{"schema":2,"rules":[{"id":"t1","name":"Injected","proto":"udp","local_port":41000}]}'
echo softcenter_module_ratatoskr_install >"${FW}/dbus.hook"
cat >"${FW}/dbus.hook.sh" <<EOF
printf '%s' '${INJECTED}' >"${CONF}/config.json"
mkdir "${RUN}/ctl.sock"
EOF
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "upgrade with a failing start succeeded: ${out}"
[ "$(cat "${CONF}/config.json")" = "${INJECTED}" ] || fail "the write during the upgrade was lost: $(cat "${CONF}/config.json")"
kept=$(find "${CONF}" -name 'config.json.pre-upgrade.*' | head -n 1)
[ -n "${kept}" ] && [ "$(cat "${kept}")" = "${cfg_old}" ] || fail "the config before the upgrade was not kept: ${out}"
[ "$(stat -c %a "${kept}")" = 600 ] || fail "kept config mode"
ok "a config write during an upgrade stays; the config before it is kept beside it"

echo "${out}" | grep -q '恢复没有全部完成' || fail "rollback without the old daemon reported success: ${out}"
grep -q '^stage=rollback_failed$' "${RUN}/install.lock/owner" || fail "lock stage: $(cat "${RUN}/install.lock/owner")"
backup=$(sed -n 's/^backup=//p' "${RUN}/install.lock/owner")
first_token=$(sed -n 's/^token=//p' "${RUN}/install.lock/owner")
[ -f "${backup}/complete" ] || fail "the backup of a failed rollback is gone"
out=$(sh "${KS}/scripts/uninstall_ratatoskr.sh" 2>&1) && fail "uninstall over an unfinished install: ${out}"
echo "${out}" | grep -q '上次安装没有完成' || fail "uninstall message: ${out}"
[ -f "${backup}/complete" ] || fail "uninstall removed the backup"
grep -q "^backup=${backup}$" "${RUN}/install.lock/owner" || fail "uninstall dropped the lock"
[ -x "${CTL}" ] && [ -f "${SCRIPT}" ] || fail "uninstall removed files over an unfinished install"
ok "a rollback that cannot restart the old daemon keeps its backup; uninstall waits for it"

unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "takeover whose restore fails again: ${out}"
echo "${out}" | grep -q '用上次的备份恢复失败' || fail "takeover message: ${out}"
[ -f "${backup}/complete" ] || fail "the takeover lost the backup"
grep -q "^backup=${backup}$" "${RUN}/install.lock/owner" || fail "the lock no longer names the backup: $(cat "${RUN}/install.lock/owner")"
orig=$(sed -n 's/^migrated_by=//p' "${RUN}/install.lock/owner")
[ "${orig}" = "${first_token}" ] || fail "the takeover's lock lost the first install's token: $(cat "${RUN}/install.lock/owner")"
ok "a takeover whose restore fails again keeps the backup and the lock"

# --- a takeover cut short keeps the backup, the lock and the token -----------------
rmdir "${RUN}/ctl.sock"
# $1: what was cut short. The backup and a lock that names it with the
# first install's migration token stay; uninstall waits for them.
cut_short() {
	echo "${out}" | grep -q '用上次的备份恢复没有完成' || fail "$1: message: ${out}"
	[ -f "${backup}/complete" ] || fail "$1: the backup is gone"
	grep -q "^backup=${backup}$" "${RUN}/install.lock/owner" || fail "$1: lock: $(cat "${RUN}/install.lock/owner")"
	grep -qxF "migrated_by=${orig}" "${RUN}/install.lock/owner" || fail "$1: token: $(cat "${RUN}/install.lock/owner")"
	grep -Eq '^stage=rollback(_failed)?$' "${RUN}/install.lock/owner" || fail "$1: stage: $(cat "${RUN}/install.lock/owner")"
	_u=$(sh "${KS}/scripts/uninstall_ratatoskr.sh" 2>&1) && fail "$1: uninstall over it: ${_u}"
	echo "${_u}" | grep -q '上次安装没有完成' || fail "$1: uninstall message: ${_u}"
	[ -f "${backup}/complete" ] || fail "$1: uninstall removed the backup"
	grep -qxF "migrated_by=${orig}" "${RUN}/install.lock/owner" || fail "$1: uninstall changed the lock"
}
# Exit before or after publishing a replacement owner, even before
# install.sh has installed its own EXIT handler. Repeat on the same backup.
for point in move writing written stage flag wait life; do
	unpack "${PKG}"
	inst=/tmp/ratatoskr/install.sh
	helper=/tmp/ratatoskr/scripts/ratatoskr_config.sh
	case "${point}" in
	move) sed -i '/mv .*_stale.*return 1/a exit 143' "${helper}" ;;
	writing) sed -i '/lock_write .*_stage.*return 1/i exit 143' "${helper}" ;;
	written) sed -i '/lock_write .*_stage.*return 1/a exit 143' "${helper}" ;;
	stage) sed -i '/^STAGE=.*LOCK_BACKUP/a exit 143' "${inst}" ;;
	flag) sed -i '/|| TAKING_OVER=1/a exit 143' "${inst}" ;;
	wait) sed -i '/^life_take 120/i exit 143' "${inst}" ;;
	life) sed -i 's/^life_take 120 ||/false ||/' "${inst}" ;;
	esac
	out=$(sh "${inst}" 2>&1)
	rc=$?
	if [ "${point}" = life ]; then
		[ "${rc}" = 1 ] || fail "life failure: ${out}"
	else
		[ "${rc}" = 143 ] || fail "missed ${point}: ${out}"
	fi
	[ -f "${backup}/complete" ] || fail "lost backup at ${point}"
	_u=$(sh "${KS}/scripts/uninstall_ratatoskr.sh" 2>&1) && fail "uninstall after ${point}"
	echo "${_u}" | grep -q '上次安装没有完成' || fail "${point}: ${_u}"
	grep -qxF "migrated_by=${orig}" "${RUN}/install.lock/owner" || fail "token after ${point}"
	grep -qxF "backup=${backup}" "${RUN}/install.lock/owner" || fail "lock after ${point}"
	unpack "${PKG}"
	sed -i '/先用它的备份恢复/a exit 143' "${inst}"
	out=$(sh "${inst}" 2>&1)
	cut_short "retake ${point}"
done
ok "every interrupted transfer and lifecycle lock failure can be taken over again"
# In the config restore: the package's ratatoskrctl gets the signal.
unpack "${PKG}"
mv /tmp/ratatoskr/bin/ratatoskrctl /tmp/pkg-ctl
cat >/tmp/ratatoskr/bin/ratatoskrctl <<EOF
#!/bin/sh
[ "\$1" = config-restore ] && sh ${FW}/kill-installer
exec /tmp/pkg-ctl "\$@"
EOF
chmod 755 /tmp/ratatoskr/bin/ratatoskrctl
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "a takeover cut short in the config restore succeeded: ${out}"
rm -f /tmp/pkg-ctl
cut_short "config restore"
# In the file restore: the first copy from the backup.
cat >"${FWBIN}/cp" <<EOF
#!/bin/sh
case "\$*" in
*/save.*)
	if [ -f ${FW}/kill.cp ]; then
		rm -f ${FW}/kill.cp
		sh ${FW}/kill-installer
	fi
	;;
esac
exec /bin/cp "\$@"
EOF
chmod 755 "${FWBIN}/cp"
touch "${FW}/kill.cp"
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "a takeover cut short in the file restore succeeded: ${out}"
/bin/rm -f "${FWBIN}/cp"
[ ! -e "${FW}/kill.cp" ] || fail "the file restore was not reached: ${out}"
cut_short "file restore"
# In the dbus restore.
echo ratatoskr_enable >"${FW}/dbus.hook"
echo "sh ${FW}/kill-installer" >"${FW}/dbus.hook.sh"
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "a takeover cut short in the dbus restore succeeded: ${out}"
[ ! -e "${FW}/dbus.hook" ] || fail "the dbus restore was not reached: ${out}"
cut_short "dbus restore"
# While the old daemon starts again.
echo "sh ${FW}/kill-installer" >"${FW}/cru.hook.a"
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "a takeover cut short in the restart succeeded: ${out}"
[ ! -e "${FW}/cru.hook.a" ] || fail "the restart was not reached: ${out}"
cut_short "restart of the old daemon"
running || fail "the old daemon of the cut takeover is not running"
ok "a takeover cut short in any restore step keeps the backup, the lock and the token"

# --- a takeover never ends a daemon that answers busy, stopping or refused ---------
REAL=/tmp/real-ctl
cp "${CTL}" "${REAL}"
before=$(real_ident)
[ -n "${before}" ] || fail "no daemon before the takeover with ping faults"
# ping says what ping.reply says, with exit ping.rc; stop fails.
cat >/tmp/ctl-wrap <<EOF
#!/bin/sh
case "\$1" in
ping)
	cat ${FW}/ping.reply
	exit "\$(cat ${FW}/ping.rc)"
	;;
stop) exit 1 ;;
esac
exec ${REAL} "\$@"
EOF
chmod 755 /tmp/ctl-wrap
cp /tmp/ctl-wrap "${CTL}.new" && mv -f "${CTL}.new" "${CTL}"
for c in '5 {"running":true,"code":"busy"}' '4 {"running":false,"phase":"stopping"}' \
	'1 {"running":null,"code":"permission","error":"x"}'; do
	echo "${c%% *}" >"${FW}/ping.rc"
	echo "${c#* }" >"${FW}/ping.reply"
	unpack "${PKG}"
	out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "a takeover over a daemon that answered ${c} succeeded: ${out}"
	echo "${out}" | grep -q '新版本的后台服务没有退出' || fail "takeover with ${c}: ${out}"
	[ "$(real_ident)" = "${before}" ] || fail "a takeover ended a daemon that answered ${c}"
	cut_short "takeover with ${c}"
done
cp "${REAL}" "${CTL}.new" && mv -f "${CTL}.new" "${CTL}"
ok "a takeover never ends a daemon that is busy, stopping or refuses the check"

unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "install after the fix: ${out}"
echo "${out}" | grep -q '先用它的备份恢复' || fail "no restore from the backup: ${out}"
running || fail "daemon after the takeover"
[ "$(cat "${CONF}/config.json")" = "${INJECTED}" ] || fail "the kept write was lost at the end"
no_leftovers "takeover"
rm -f "${CONF}"/config.json.pre-upgrade.*
ok "the next install restores from the backup, then upgrades"

# --- a rollback never ends a daemon that answers busy, stopping or refused ---------
# After the files, the new daemon starts; its ratatoskrctl then answers
# with the fault and cannot stop it, and a dbus write fails.
for c in '5 {"running":true,"code":"busy"}' '4 {"running":false,"phase":"stopping"}' \
	'1 {"running":null,"code":"permission","error":"x"}'; do
	echo "${c%% *}" >"${FW}/ping.rc"
	echo "${c#* }" >"${FW}/ping.reply"
	echo softcenter_module_ratatoskr_install >"${FW}/dbus.hook"
	cat >"${FW}/dbus.hook.sh" <<EOF
sh ${SCRIPT} start
cp ${CTL} ${REAL}
${REAL} ping --json | sed -n 's/.*"boot_id":"\([0-9a-f]*\)".*"pid":\([0-9]*\).*/\2 \1/p' >${FW}/hooked
cp /tmp/ctl-wrap ${CTL}.new && mv -f ${CTL}.new ${CTL}
EOF
	echo softcenter_module_ratatoskr_version >"${FW}/dbus.fail"
	unpack "${PKG}"
	out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "an upgrade whose rollback met a daemon that answered ${c} succeeded: ${out}"
	rm -f "${FW}/dbus.fail"
	echo "${out}" | grep -q '新版本的后台服务没有退出' || fail "rollback with ${c}: ${out}"
	hooked=$(cat "${FW}/hooked")
	[ -n "${hooked}" ] && [ "$(real_ident)" = "${hooked}" ] || fail "a rollback ended a daemon that answered ${c}: ${out}"
	grep -q '^stage=rollback_failed$' "${RUN}/install.lock/owner" || fail "rollback with ${c}: lock: $(cat "${RUN}/install.lock/owner")"
	backup=$(sed -n 's/^backup=//p' "${RUN}/install.lock/owner")
	[ -f "${backup}/complete" ] || fail "rollback with ${c}: the backup is gone"
	cp "${REAL}" "${CTL}.new" && mv -f "${CTL}.new" "${CTL}"
	unpack "${PKG}"
	out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "takeover after the rollback with ${c}: ${out}"
	running || fail "daemon after the takeover with ${c}"
	no_leftovers "rollback with ${c}"
done
rm -f "${FW}/ping.rc" "${FW}/ping.reply" "${FW}/hooked" "${REAL}" /tmp/ctl-wrap
ok "a rollback never ends a daemon that is busy, stopping or refuses the check; it keeps the backup"

# --- a dbus read-back that fails is a failure, an empty value too ------------------
dbus set softcenter_module_ratatoskr_description=
echo softcenter_module_ratatoskr_install >"${FW}/dbus.hook"
echo "echo softcenter_module_ratatoskr_description >${FW}/dbus.getfail" >"${FW}/dbus.hook.sh"
echo softcenter_module_ratatoskr_version >"${FW}/dbus.fail"
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) && fail "an upgrade whose dbus restore could not be read back succeeded: ${out}"
rm -f "${FW}/dbus.fail"
[ ! -e "${FW}/dbus.getfail" ] || fail "the read-back was not reached: ${out}"
echo "${out}" | grep -q '恢复 dbus 设置失败' || fail "a failed read-back passed: ${out}"
grep -q '^stage=rollback_failed$' "${RUN}/install.lock/owner" || fail "read-back: lock: $(cat "${RUN}/install.lock/owner")"
backup=$(sed -n 's/^backup=//p' "${RUN}/install.lock/owner")
[ -f "${backup}/complete" ] || fail "the backup is gone after a failed read-back"
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "retry after a failed read-back: ${out}"
running || fail "daemon after the retry"
no_leftovers "dbus read-back"
ok "a dbus read-back that fails keeps the rollback's backup; the next install finishes"

# --- uninstall that cannot finish changes nothing ---------------------------------
printf '%s\n' '-A RATATOSKR_DNAT -i eth0 -p udp -m udp --dport 1 -j DNAT --to-destination 192.168.77.9:1' >"${NAT}/RATATOSKR_DNAT"
touch "${FW}/iptables.xfail"
if out=$(sh "${KS}/scripts/uninstall_ratatoskr.sh" 2>&1); then
	rm -f "${FW}/iptables.xfail"
	fail "uninstall with a stuck chain succeeded: ${out}"
fi
rm -f "${FW}/iptables.xfail"
if [ ! -x "${CTL}" ] || [ ! -f "${SCRIPT}" ]; then
	fail "aborted uninstall removed files"
fi
cru l | grep -q ratatoskr_watchdog || fail "aborted uninstall removed the watchdog"
running || fail "aborted uninstall left the daemon stopped: ${out}"
no_leftovers "aborted uninstall"
out=$(RATATOSKR_RUN=/tmp sh "${KS}/scripts/uninstall_ratatoskr.sh" 2>&1) && fail "uninstall with RUN=/tmp: ${out}"
[ -x "${CTL}" ] || fail "uninstall with a shared run directory removed files"
ok "uninstall stops before removing anything when the DNAT stays or the run directory is not ours"

# --- disable and uninstall ------------------------------------------------------
res=$(rpc disable s)
echo "${res}" | grep -q '"enabled":false,"running":false,"daemon":"stopped","watchdog":false,"fw_cleared":true,"ok":true' || fail "disable: ${res}"
cru l | grep -q ratatoskr_watchdog && fail "watchdog kept"
[ ! -e "${NAT}/RATATOSKR_DNAT" ] || fail "disable kept the chain"
ok "disable"

# Disabled, without the watchdog: the prune job still removes what a page
# left behind, starts nothing, and waits for an install.
cru l | grep -q '#ratatoskr_prune#' || fail "no prune job while disabled: $(cru l)"
touch -d "2020-01-01 00:00:00" /tmp/upload/ratatoskr_rpc_r99999999996.req
sh "${SCRIPT}" prune
[ ! -e /tmp/upload/ratatoskr_rpc_r99999999996.req ] || fail "the prune job kept an orphan request"
running && fail "the prune job started the daemon"
sh -c 'sleep 60; :' install-holder &
holder=$!
sleep 1
mkdir "${LOCKD}"
printf 'pid=%s\nkind=install\nstarted=0\nstart_time=%s\nstage=files\ntoken=x\nbackup=\n' "${holder}" "$(started "${holder}")" >"${LOCKD}/owner"
touch -d "2020-01-01 00:00:00" /tmp/upload/ratatoskr_rpc_r99999999995.req
sh "${SCRIPT}" prune
[ -e /tmp/upload/ratatoskr_rpc_r99999999995.req ] || fail "the prune job ran during an install"
kill "${holder}"
wait "${holder}" 2>/dev/null
rm -rf "${LOCKD}" /tmp/upload/ratatoskr_rpc_r99999999995.req
ok "while disabled the prune job removes old requests, starts nothing and waits for installs"

touch "${FW}/dbus.listfail"
out=$(sh "${KS}/scripts/uninstall_ratatoskr.sh" 2>&1) && fail "uninstall with a failing dbus list: ${out}"
rm -f "${FW}/dbus.listfail"
echo "${out}" | grep -q 'dbus-list:ratatoskr_' || fail "list failure not reported: ${out}"
for f in "${CTL}" "${SCRIPT}" "${KS}/scripts/uninstall_ratatoskr.sh"; do
	[ -e "${f}" ] || fail "a failed uninstall removed ${f}"
done
echo ratatoskr_enable >"${FW}/dbus.removefail"
out=$(sh "${KS}/scripts/uninstall_ratatoskr.sh" 2>&1) && fail "uninstall with a failing dbus remove: ${out}"
rm -f "${FW}/dbus.removefail"
echo "${out}" | grep -q 'dbus-remove:ratatoskr_enable' || fail "remove failure not reported: ${out}"
[ -x "${CTL}" ] || fail "a failed uninstall removed ratatoskrctl"
no_leftovers "failed uninstall"
ok "an uninstall that cannot list or remove dbus keys says so and can run again"

for op in d l; do
	touch "${FW}/cru.fail.${op}"
	out=$(sh "${KS}/scripts/uninstall_ratatoskr.sh" 2>&1) && fail "uninstall with a failing cru ${op}: ${out}"
	[ ! -e "${FW}/cru.fail.${op}" ] || fail "uninstall did not reach cru ${op}"
	echo "${out}" | grep -q 'cru:ratatoskr_watchdog' || fail "cru ${op} failure not reported: ${out}"
	for f in "${CTL}" "${SCRIPT}" "${KS}/scripts/uninstall_ratatoskr.sh"; do
		[ -e "${f}" ] || fail "an uninstall with a failing cru ${op} removed ${f}"
	done
	no_leftovers "cru ${op}"
done
ok "an uninstall whose cru cannot remove or list a job says so and can run again"

out=$(sh "${KS}/scripts/uninstall_ratatoskr.sh" 2>&1) || fail "uninstall: ${out}"
left=$(find "${KS}" -name '*ratatoskr*' | grep -v "^${KS}/configs/ratatoskr")
[ -z "${left}" ] || fail "left behind: ${left}"
[ -z "$(dbus list ratatoskr_)$(dbus list softcenter_module_ratatoskr_)" ] || fail "dbus keys left"
[ -f "${CONF}/config.json" ] || fail "uninstall removed the config"
[ ! -e "${RUN}" ] || fail "run directory left: $(ls -A "${RUN}")"
cru l | grep -q 'ratatoskr_' && fail "cru jobs left: $(cru l)"
ok "uninstall removes everything but the config"

cfg_before=$(cat "${CONF}/config.json")
unpack "${PKG}"
out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "reinstall: ${out}"
echo "${out}" | grep -q '已读取保留的配置' || fail "reinstall message: ${out}"
[ "$(cat "${CONF}/config.json")" = "${cfg_before}" ] || fail "reinstall changed the config"
[ "$(dbus get ratatoskr_enable)" = 0 ] || fail "reinstall must not enable"
running && fail "reinstall started the daemon"
cru l | grep -q '#ratatoskr_prune#' || fail "reinstall did not add the prune job"
ok "reinstall reads the kept config and stays disabled"

# --- uninstall removes its last files one at a time --------------------------------
# rm fails for the path in rm.fail; every call goes to rm.log.
cat >"${FWBIN}/rm" <<'EOF'
#!/bin/sh
echo "rm $*" >>/opt/fw/rm.log
for a; do
	if [ "${a}" = "$(cat /opt/fw/rm.fail 2>/dev/null)" ]; then
		echo "rm: can't remove '${a}': Permission denied" >&2
		exit 1
	fi
done
exec /bin/rm "$@"
EOF
chmod 755 "${FWBIN}/rm"
UNI="${KS}/scripts/uninstall_ratatoskr.sh"
for f in "${CTL}" "${SCRIPT}" "${UNI}"; do
	: >"${FW}/rm.log"
	echo "${f}" >"${FW}/rm.fail"
	out=$(sh "${UNI}" 2>&1) && fail "uninstall with ${f} stuck: ${out}"
	echo "${out}" | grep -qF "${f}" || fail "stuck ${f} not reported: ${out}"
	grep -q 'lifecycle\.lock$' "${FW}/rm.log" && fail "uninstall removed the lifecycle lock with the run files: $(cat "${FW}/rm.log")"
	# What came before the stuck file is gone; it and what comes after stay.
	case "${f}" in
	"${CTL}") [ -x "${CTL}" ] && [ -f "${SCRIPT}" ] && [ -f "${UNI}" ] ;;
	"${SCRIPT}") [ ! -e "${CTL}" ] && [ -f "${SCRIPT}" ] && [ -f "${UNI}" ] ;;
	*) [ ! -e "${CTL}" ] && [ ! -e "${SCRIPT}" ] && [ -f "${UNI}" ] ;;
	esac || fail "uninstall with ${f} stuck: $(ls -l "${KS}/bin" "${KS}/scripts")"
	no_leftovers "stuck ${f}"
	rm -f "${FW}/rm.fail"
	out=$(sh "${UNI}" 2>&1) || fail "uninstall again after ${f}: ${out}"
	left=$(find "${KS}" -name '*ratatoskr*' | grep -v "^${KS}/configs/ratatoskr")
	[ -z "${left}" ] || fail "left behind after ${f}: ${left}"
	[ ! -e "${RUN}" ] || fail "run directory left after ${f}: $(ls -A "${RUN}")"
	cru l | grep -q 'ratatoskr_' && fail "cru jobs left after ${f}: $(cru l)"
	unpack "${PKG}"
	out=$(sh /tmp/ratatoskr/install.sh 2>&1) || fail "reinstall after ${f}: ${out}"
done
/bin/rm -f "${FWBIN}/rm" "${FW}/rm.log"
ok "uninstall stops at the first of its last files that stays, and the next run finishes"

say "all ${N} checks passed"
