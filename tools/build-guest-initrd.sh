#!/bin/bash
# The Linux guest's initrd (INITRD on the boot partition): BusyBox and the few
# modules its virtual hardware needs to reach the root disk. Debian's own
# image is 36 MB and looks for hardware that can't be there, which took three
# seconds of every start. Run as root in WSL Debian:
#
#   bash tools/build-guest-initrd.sh ROOT-IMAGE DEBIAN-INITRD OUTPUT
set -euo pipefail
IMAGE=$1; DEBIAN=$2; OUTPUT=$3
WORK=$(mktemp -d); ROOT=$WORK/root; OLD=$WORK/old; NEW=$WORK/new
mkdir -p "$ROOT" "$OLD" "$NEW"/{bin,dev,proc,sys,run,root,modules}
mount -o loop,ro "$IMAGE" "$ROOT"
trap 'umount "$ROOT" 2>/dev/null || true; rm -rf "$WORK"' EXIT
KVER=$(ls "$ROOT/usr/lib/modules" | head -n 1)
# Debian's image is several archives in a row: the modules are in the first,
# and cpio complains about what follows it.
( cd "$OLD"; cpio -idm --quiet < "$DEBIAN" 2>/dev/null ) || true
[ -d "$OLD/usr/lib/modules/$KVER" ] || { echo "no modules for $KVER in $DEBIAN" >&2; exit 1; }
cp "$(readlink -f "$ROOT/bin/busybox")" "$NEW/bin/busybox"
if ldd "$NEW/bin/busybox" >/dev/null 2>&1; then echo "busybox must be static" >&2; exit 1; fi
# In the order they depend on each other.
order=()
add() {
  local name=$1 file dep
  [[ " ${order[*]:-} " == *" $name "* ]] && return
  file=$(find "$OLD/usr/lib/modules/$KVER" "$ROOT/usr/lib/modules/$KVER" \( -name "$name.ko*" -o -name "${name//_/-}.ko*" \) 2>/dev/null | head -n 1)
  [ -n "$file" ] || { grep -q "/${name//_/[-_]}.ko" "$ROOT/usr/lib/modules/$KVER/modules.builtin" && return; echo "module $name not found" >&2; exit 1; }
  for dep in $(modinfo -F depends "$file" | tr ',' ' '); do add "$dep"; done
  order+=("$name")
  case $file in *.xz) xz -dc "$file" ;; *) cat "$file" ;; esac > "$NEW/modules/$name.ko"
}
# ext4 asks for crc32c by name, which its dependencies don't say.
for module in crc32c_generic crc32c_intel virtio_blk ext4 virtio_net; do add "$module"; done
cat > "$NEW/init" <<INIT
#!/bin/busybox sh
BB=/bin/busybox
\$BB mount -t proc proc /proc
\$BB mount -t sysfs sysfs /sys
\$BB mount -t devtmpfs devtmpfs /dev
for m in ${order[*]}; do \$BB insmod /modules/\$m.ko; done
n=0
until [ -b /dev/vda ] || [ \$n -ge 200 ]; do \$BB usleep 10000; n=\$((n+1)); done
\$BB mount -t ext4 -o ro /dev/vda /root || { echo "AEROS_LINUX_ROOT_FAILED"; exec \$BB sh; }
for d in dev sys proc; do \$BB mount -o move /\$d /root/\$d; done
exec \$BB switch_root /root /sbin/init
INIT
chmod 755 "$NEW/init"
( cd "$NEW"; find . | cpio -o -H newc --quiet | gzip -1 ) > "$OUTPUT"
echo "modules: ${order[*]}"; ls -la "$OUTPUT"
