#!/bin/bash
# Gives an existing Linux guest root image sound through AerOS's virtio
# sound card (kernel/src/svm_snd.rs) without rebuilding it: the five ALSA
# modules, /etc/asound.conf (tools/asound-aeros.conf), the watcher that
# tells AerOS which app plays (tools/aeros-audio-watch.sh) and the init
# lines that start them. Only the read-only root is touched. Run as root in
# WSL Debian with Debian's modules unpacked in ~rootx/kpkg, after
# tools/build-virtio-snd.sh (safe to run again on an image that has sound):
#
#   bash tools/add-sound.sh /mnt/c/.../root-image
set -euo pipefail
IMAGE=$1
WIN=$(cd "$(dirname "$0")/.." && pwd)
ROOT=/mnt/aeros-sound-root
mkdir -p "$ROOT"
mount -o loop "$IMAGE" "$ROOT"
trap 'umount "$ROOT" 2>/dev/null || true' EXIT
KVER=$(ls "$ROOT/usr/lib/modules" | head -n 1)
SRC=/home/rootx/kpkg/x/usr/lib/modules/$KVER
DST=$ROOT/usr/lib/modules/$KVER
for module in sound/soundcore sound/core/snd sound/core/snd-timer sound/core/snd-pcm sound/virtio/virtio_snd; do
  mkdir -p "$DST/kernel/$(dirname $module)"
  cp "$SRC/kernel/$module.ko.xz" "$DST/kernel/$module.ko.xz"
done
# virtio_snd with the stall fix (tools/build-virtio-snd.sh) wins over Debian's.
install -D -m 644 "$WIN/build/virtio_snd.ko.xz" "$DST/updates/virtio_snd.ko.xz"
chroot "$ROOT" depmod -a "$KVER"
install -D -m 644 "$WIN/tools/asound-aeros.conf" "$ROOT/etc/asound.conf"
install -D -m 755 "$WIN/tools/aeros-audio-watch.sh" "$ROOT/usr/local/sbin/aeros-audio-watch"
if ! grep -q aeros-audio-watch "$ROOT/sbin/init"; then
  grep -q '^# Big readahead on the virtio disk' "$ROOT/sbin/init"
  sed -i 's|^# Big readahead on the virtio disk|# Sound through AerOS'"'"'s virtio sound card (tools/add-sound.sh).\nif modprobe virtio_snd 2>/dev/null; then\n  echo "AEROS_LINUX_SOUND $($BB head -n 1 /proc/asound/cards 2>/dev/null)"\n  /usr/local/sbin/aeros-audio-watch \&\nfi\n&|' "$ROOT/sbin/init"
fi
grep -n -A4 "virtio sound card" "$ROOT/sbin/init"
ls -la "$DST/kernel/sound" "$DST/kernel/sound/core" "$DST/kernel/sound/virtio"
df -h "$ROOT" | tail -n 1
