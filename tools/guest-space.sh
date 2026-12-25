#!/bin/bash
# Lets the Linux guest look after its app area: checks and mends it at the
# start (there is no clean shutdown), and grows it when AerOS joined more room
# to the disk (kernel/src/linuxspace.rs). Run as root in WSL Debian, on a root
# directory that is mounted for it (tools/guest-base.sh). Safe to run again.
#
#   bash tools/guest-space.sh ROOT-DIRECTORY
set -euo pipefail
ROOT=${1:?root directory}
WIN=$(cd "$(dirname "$0")/.." && pwd)
in_root() { DEBIAN_FRONTEND=noninteractive LC_ALL=C chroot "$ROOT" "$@"; }
if [ ! -x "$ROOT/usr/sbin/resize2fs" ] || [ ! -x "$ROOT/usr/sbin/e2fsck" ]; then
  trap 'umount "$ROOT/run" "$ROOT/proc" "$ROOT/dev" 2>/dev/null || true' EXIT
  mount --bind /dev "$ROOT/dev"
  mount -t proc proc "$ROOT/proc"
  mount -t tmpfs tmpfs "$ROOT/run"
  cp /etc/resolv.conf "$ROOT/run/resolv.conf"
  mkdir -p "$ROOT/run/archives/partial"
  in_root apt-get update -qq
  in_root apt-get install -y -qq --no-install-recommends -o Dir::Cache::archives=/run/archives e2fsprogs
  in_root apt-get clean
  rm -rf "$ROOT"/var/lib/apt/lists/* "$ROOT"/var/log/apt "$ROOT"/var/log/dpkg.log
fi
install -D -m 755 "$WIN/tools/aeros-space.sh" "$ROOT/usr/local/sbin/aeros-space"
sed -i 's|^\( *\)/sbin/e2fsck -p /dev/loop0 >/dev/null 2>&1$|\1/usr/local/sbin/aeros-space check /dev/loop0|' "$ROOT/sbin/init"
grep -q 'aeros-space grow' "$ROOT/sbin/init" ||
  sed -i 's|^\( *\)echo "AEROS_LINUX_DATA_OK |\1/usr/local/sbin/aeros-space grow /dev/loop0\n&|' "$ROOT/sbin/init"
[ "$(grep -c 'aeros-space \(check\|grow\) /dev/loop0' "$ROOT/sbin/init")" = 2 ]
[[ $(in_root /usr/sbin/resize2fs 2>&1 || true) == *Usage* ]]
