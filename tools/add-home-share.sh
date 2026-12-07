#!/bin/bash
# Adds the AerOS home share to an existing Linux guest root image (ROOTFS or
# build/rootfs-disk.img) without rebuilding it: the 9p kernel modules,
# /usr/local/sbin/aeros-share and the line in /sbin/init that runs it. Only
# the read-only root at the start of the image is touched, never the data
# area behind it. Run as root in WSL Debian:
#
#   bash tools/add-home-share.sh /mnt/c/.../ROOTFS
set -euo pipefail
IMAGE=$1
WIN=$(cd "$(dirname "$0")/.." && pwd)
ROOT=/mnt/aeros-share-root
CLOUD=/mnt/aeros-cloud
mkdir -p "$ROOT" "$CLOUD"
mount -o loop "$IMAGE" "$ROOT"
trap 'umount "$CLOUD" 2>/dev/null || true; umount "$ROOT" 2>/dev/null || true' EXIT
KVER=$(ls "$ROOT/usr/lib/modules" | head -n 1)
mount -o loop,ro "$WIN/build/linux-extract/0.img" "$CLOUD"
SRC=$CLOUD/usr/lib/modules/$KVER
DST=$ROOT/usr/lib/modules/$KVER
for module in fs/netfs/netfs fs/9p/9p net/9p/9pnet net/9p/9pnet_virtio; do
  mkdir -p "$DST/kernel/$(dirname $module)"
  cp "$SRC/kernel/$module.ko.xz" "$DST/kernel/$module.ko.xz"
done
umount "$CLOUD"
chroot "$ROOT" depmod -a "$KVER"
install -D -m 755 "$WIN/tools/aeros-share.sh" "$ROOT/usr/local/sbin/aeros-share"
if ! grep -q aeros-share "$ROOT/sbin/init"; then
  grep -q '^# Big readahead on the virtio disk' "$ROOT/sbin/init"
  sed -i 's|^# Big readahead on the virtio disk|# AerOS'"'"'s home folder for Linux apps (tools/aeros-share.sh).\n[ -x /usr/local/sbin/aeros-share ] \&\& /usr/local/sbin/aeros-share\n&|' "$ROOT/sbin/init"
fi
grep -n -A1 "home folder for Linux apps" "$ROOT/sbin/init"
df -h "$ROOT" | tail -n 1
