#!/bin/busybox sh
# Mounts AerOS's home folder (the hypervisor's virtio-9p share "aeroshome",
# kernel/src/ninep.rs) and links its folders into the Linux home, so Linux
# apps open and save the same Documents, Downloads, Pictures... as AerOS.
# Installed into the guest as /usr/local/sbin/aeros-share; init runs it.
BB=/bin/busybox
SHARE=/run/aeros-home
modprobe 9pnet_virtio 2>/dev/null && modprobe 9p 2>/dev/null || { echo "AEROS_LINUX_SHARE none (no 9p)"; exit 0; }
$BB mkdir -p $SHARE
if ! mount -t 9p -o trans=virtio,version=9p2000.L,msize=131072,cache=none,access=any aeroshome $SHARE 2>/dev/null; then
  echo "AEROS_LINUX_SHARE none"
  exit 0
fi
for name in Documents Downloads Pictures Music Videos Desktop Notes; do
  [ -d "$SHARE/$name" ] && [ ! -e "$HOME/$name" ] && $BB ln -s "$SHARE/$name" "$HOME/$name"
done
$BB ln -sfn $SHARE "$HOME/AerOS"
$BB mkdir -p "$HOME/.config/gtk-3.0"
{
  for pair in DOCUMENTS:Documents DOWNLOAD:Downloads PICTURES:Pictures MUSIC:Music VIDEOS:Videos DESKTOP:Desktop; do
    [ -d "$SHARE/${pair#*:}" ] && echo "XDG_${pair%%:*}_DIR=\"\$HOME/${pair#*:}\""
  done
} > "$HOME/.config/user-dirs.dirs"
echo "file://$SHARE AerOS" >> "$HOME/.config/gtk-3.0/bookmarks"
echo "AEROS_LINUX_SHARE_OK $($BB ls $SHARE | $BB tr '\n' ' ')"
