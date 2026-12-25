#!/bin/bash
# Brings an existing Linux guest root image's start up to date with
# tools/build-debian-rootfs.sh without rebuilding it: the processor backtrace
# only in the test that reads it, the short speed report, the apps read in at
# the start, Firefox with its prepared profile and the agent. Safe to run
# again. Run as root in WSL Debian, with the profile from
# tools/make-firefox-profile.sh in /root/aeros-ffprofile (or FFPROFILE):
#
#   bash tools/update-guest-start.sh ROOT-IMAGE
set -euo pipefail
WIN=$(cd "$(dirname "$0")/.." && pwd)
ROOT=$(mktemp -d)
mount -o loop "$1" "$ROOT"
trap 'umount "$ROOT" 2>/dev/null || true; rmdir "$ROOT"' EXIT
INIT=$ROOT/sbin/init
gcc -O2 -static -pthread -o "$ROOT/usr/local/sbin/aeros-guest-bench" "$WIN/tools/guest-bench.c"
grep -q 'qw debug /proc/cmdline' "$INIT" ||
  sed -i "s|^if \[ \"\$(\$BB grep -c '^processor' /proc/cpuinfo)\" -gt 1 \]; then|if \$BB grep -qw debug /proc/cmdline \&\& [ \"\$(\$BB grep -c '^processor' /proc/cpuinfo)\" -gt 1 ]; then|" "$INIT"
grep -q 'aeros-guest-bench' "$INIT" ||
  sed -i 's|^echo "Welcome to Linux inside AerOS"|[ -x /usr/local/sbin/aeros-guest-bench ] \&\& ( $BB sleep 45; /usr/local/sbin/aeros-guest-bench ) \&\n\n&|' "$INIT"
for tool in aeros-firefox aeros-ffprofile; do
  install -D -m 755 "$WIN/tools/$tool.sh" "$ROOT/usr/local/bin/$tool"
done
install -D -m 755 "$WIN/tools/aeros-warm.sh" "$ROOT/usr/local/sbin/aeros-warm"
for tool in install run; do
  install -D -m 755 "$WIN/tools/aeros-$tool.py" "$ROOT/usr/local/bin/aeros-$tool"
done
install -D -m 755 "$WIN/tools/aeros-downloads.py" "$ROOT/usr/local/sbin/aeros-downloads"
install -D -m 755 "$WIN/tools/aeros-net.sh" "$ROOT/usr/local/bin/aeros-net"
gcc -O2 -Wall -o "$ROOT/usr/local/bin/aeros-agent" "$WIN/tools/aeros-agent.c" -lX11 -lXfixes -lXcomposite -lXdamage -lXext
bash "$WIN/tools/guest-looks.sh" "$ROOT"
bash "$WIN/tools/guest-terminal.sh" "$ROOT"
PROFILE=${FFPROFILE:-/root/aeros-ffprofile}
rm -rf "$ROOT/usr/share/aeros/ffprofile"
mkdir -p "$ROOT/usr/share/aeros/ffprofile"
cp -a "$PROFILE/." "$ROOT/usr/share/aeros/ffprofile/"
# The old warm-up (25 seconds in, without Firefox) becomes aeros-warm.
grep -q 'aeros-warm' "$INIT" || {
  sed -i '/^# Warm the page cache with the launcher apps/,/^  true ) &$/d' "$INIT"
  sed -i 's|^# Status heartbeat on the serial console|[ -x /usr/local/sbin/aeros-warm ] \&\& /usr/local/sbin/aeros-warm \&\n\n&|' "$INIT"
}
# The Store's Flatpak area is gone: no app fitted in it.
sed -i "/^# Flatpak's store/,/^fi$/d" "$INIT"
grep -q 'aeros-downloads' "$INIT" ||
  sed -i 's|^\[ -x /usr/local/sbin/aeros-share \].*|&\n# Notices apps a browser downloaded (tools/aeros-downloads.py).\n[ -x /usr/local/sbin/aeros-downloads ] \&\& /usr/local/sbin/aeros-downloads \&|' "$INIT"
grep -q '/dev/fd' "$INIT" ||
  sed -i "s|^\$BB mount -t tmpfs tmpfs /dev/shm|&\n# Scripts (Chrome's is one) expect these.\n\$BB ln -sfn /proc/self/fd /dev/fd|" "$INIT"
grep -q 'BB hostname aeros' "$INIT" || sed -i 's|^\$BB ifconfig lo up|&\n$BB hostname aeros|' "$INIT"
grep -q 'tcp_sent_again' "$INIT" ||
  sed -i "/AEROS_LINUX_STATUS pids/s|\$BB tr -s ' ')\"\$|\$BB tr -s ' ') \$(\$BB awk '/^Tcp: [0-9]/ {print \"tcp_in=\" \$11 \" tcp_sent_again=\" \$13}' /proc/net/snmp)\"|" "$INIT"
sh -n "$INIT"
grep -n 'qw debug\|guest-bench\|aeros-warm\|aeros-downloads\|latpak' "$INIT"
