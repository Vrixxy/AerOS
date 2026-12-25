#!/bin/bash
# Builds build/linux-extract/rootfs-debian.img: a Debian 13 root filesystem
# (debootstrap minbase + Xorg/fbdev + openbox + xterm + a browser) for the
# AerOS Linux window. The disk is exposed read-only through virtio-blk, so
# everything writable (/tmp, /run, /var/log, ...) is a tmpfs set up by
# /sbin/init, and the interface configs are generated at boot.
#
# Run inside WSL Debian as root:
#   wsl -d Debian -u root -- bash /mnt/c/Users/<you>/AerOS/tools/build-debian-rootfs.sh
# then copy the result over build/esp/ROOTFS.
#
# Needs: network access, ~2 GB of scratch space under /var/tmp, and the
# Debian cloud image's root partition (build/linux-extract/0.img, produced by
# tools/extract-debian-kernel.ps1) to borrow the kernel modules the initrd
# doesn't carry (evdev).
set -euo pipefail

WIN=${WIN:-$(cd "$(dirname "$0")/.." && pwd)}
WORK=/var/tmp/aeros-rootfs
KVER=6.12.107+deb13-amd64
SIZE_MB=${SIZE_MB:-420}
BROWSER=${BROWSER:-netsurf-gtk}
OUT_NAME=linux-extract/rootfs-debian.img
# FULL=1: a bigger image that also has Firefox (launched with F in seamless
# mode). It doesn't fit the FAT boot volume, so it is written to
# build/rootfs-disk.img for attaching as a second disk (the hypervisor picks up
# any extra disk labelled aeros-root); see tools/live-linux.ps1.
if [ -n "${FULL:-}" ]; then
  WORK=/var/tmp/aeros-rootfs-full
  SIZE_MB=${FULL_SIZE_MB:-1600}
  BROWSER=firefox-esr
  OUT_NAME=${FULL_OUT:-rootfs-disk.img}
fi

export DEBIAN_FRONTEND=noninteractive
if ! command -v debootstrap >/dev/null; then
  apt-get update -qq
  apt-get install -y -qq debootstrap
fi

# RESUME=1 skips the download/install phase and redoes only the configuration
# and image steps on an existing $WORK.
if [ -z "${RESUME:-}" ]; then
umount -R "$WORK/proc" "$WORK/sys" "$WORK/dev" 2>/dev/null || true
rm -rf "$WORK"
mkdir -p "$WORK"

BASE=busybox-static,libxcomposite1,libxdamage1,libxext6,kmod,xserver-xorg-core,xserver-xorg-video-fbdev,xserver-xorg-input-libinput,xinit,x11-xserver-utils,x11-xkb-utils,xkb-data,xauth,fontconfig,xfonts-base,fonts-dejavu-core,openbox,xterm,dbus-x11
debootstrap --variant=minbase --arch=amd64 --include="$BASE" trixie "$WORK" http://deb.debian.org/debian

mount -t proc proc "$WORK/proc"
mount --bind /dev "$WORK/dev"
chroot "$WORK" apt-get install -y --no-install-recommends $BROWSER

# ---- kernel modules the initrd lacks (evdev), plus what depmod needs ------
CLOUD=/mnt/aeros-cloud
mkdir -p "$CLOUD"
mount -o loop,ro "$WIN/build/linux-extract/0.img" "$CLOUD"
SRC=$(ls -d "$CLOUD"/usr/lib/modules/$KVER "$CLOUD"/lib/modules/$KVER 2>/dev/null | head -n 1)
DST="$WORK/usr/lib/modules/$KVER"
mkdir -p "$DST/kernel/drivers/input/mouse"
cp "$SRC/kernel/drivers/input/evdev.ko.xz" "$DST/kernel/drivers/input/"
cp "$SRC/kernel/drivers/input/mouse/psmouse.ko.xz" "$DST/kernel/drivers/input/mouse/"
cp "$SRC"/modules.builtin "$SRC"/modules.builtin.modinfo "$SRC"/modules.order "$DST/" 2>/dev/null || true
umount "$CLOUD"
chroot "$WORK" depmod -a "$KVER"
fi

# ---- extras added after the first full build (safe to re-run) ---------------
# w3m fetches and renders web pages for AerOS's browser (real TLS through
# libssl + the CA bundle); the overlay kernel module lets the store's apt
# installs write into a RAM layer over the read-only root.
EXTRAS="e2fsprogs w3m ca-certificates gpgv sqv debian-archive-keyring"
NEED=""
for pkg in $EXTRAS; do chroot "$WORK" dpkg -s $pkg >/dev/null 2>&1 || NEED="$NEED $pkg"; done
if [ -n "$NEED" ]; then
  mountpoint -q "$WORK/proc" || mount -t proc proc "$WORK/proc"
  mountpoint -q "$WORK/dev" || mount --bind /dev "$WORK/dev"
  mkdir -p "$WORK/run"
  cp /etc/resolv.conf "$WORK/run/resolv.conf"
  chroot "$WORK" apt-get update -qq
  chroot "$WORK" apt-get install -y -qq --no-install-recommends $NEED
  chroot "$WORK" apt-get clean
  rm -rf "$WORK"/var/lib/apt/lists/* "$WORK/run/resolv.conf"
  umount "$WORK/dev" "$WORK/proc" 2>/dev/null || true
fi
if [ ! -e "$WORK/usr/lib/modules/$KVER/kernel/fs/overlayfs/overlay.ko.xz" ] \
   || [ ! -e "$WORK/usr/lib/modules/$KVER/kernel/drivers/block/loop.ko.xz" ] \
   || [ ! -e "$WORK/usr/lib/modules/$KVER/kernel/net/9p/9pnet_virtio.ko.xz" ] \
   || [ ! -e "$WORK/usr/lib/modules/$KVER/kernel/drivers/virtio/virtio_input.ko.xz" ]; then
  CLOUD=/mnt/aeros-cloud
  mkdir -p "$CLOUD"
  mount -o loop,ro "$WIN/build/linux-extract/0.img" "$CLOUD"
  SRC=$(ls -d "$CLOUD"/usr/lib/modules/$KVER "$CLOUD"/lib/modules/$KVER 2>/dev/null | head -n 1)
  mkdir -p "$WORK/usr/lib/modules/$KVER/kernel/fs/overlayfs"
  cp "$SRC/kernel/fs/overlayfs/overlay.ko.xz" "$WORK/usr/lib/modules/$KVER/kernel/fs/overlayfs/"
  mkdir -p "$WORK/usr/lib/modules/$KVER/kernel/drivers/block"
  cp "$SRC/kernel/drivers/block/loop.ko.xz" "$WORK/usr/lib/modules/$KVER/kernel/drivers/block/"
  # 9p over virtio: AerOS's home folder share (tools/aeros-share.sh);
  # virtio-input: AerOS's tablet (exact pointer positions).
  for module in fs/netfs/netfs fs/9p/9p net/9p/9pnet net/9p/9pnet_virtio drivers/virtio/virtio_input; do
    mkdir -p "$WORK/usr/lib/modules/$KVER/kernel/$(dirname $module)"
    cp "$SRC/kernel/$module.ko.xz" "$WORK/usr/lib/modules/$KVER/kernel/$module.ko.xz"
  done
  umount "$CLOUD"
  chroot "$WORK" depmod -a "$KVER"
fi

# ---- static configuration -------------------------------------------------
mkdir -p "$WORK/etc/aeros" "$WORK/usr/share/udhcpc"
ln -sf /run/resolv.conf "$WORK/etc/resolv.conf"
echo aeros > "$WORK/etc/hostname"

cat > "$WORK/usr/share/udhcpc/default.script" <<'DHCP'
#!/bin/sh
case "$1" in
  bound|renew)
    /bin/busybox ifconfig $interface $ip netmask ${subnet:-255.255.255.0} up
    [ -n "$router" ] && /bin/busybox route add default gw ${router%% *} dev $interface
    : > /run/resolv.conf
    for d in $dns; do echo "nameserver $d" >> /run/resolv.conf; done ;;
esac
exit 0
DHCP
chmod 755 "$WORK/usr/share/udhcpc/default.script"

# The seamless-window agent (guest half of the host's per-app windows): built
# here against the host's libX11 headers, run against the guest's libX11.so.6
# (same Debian release).
dpkg -s libx11-dev libxfixes-dev libxcomposite-dev libxdamage-dev libxext-dev >/dev/null 2>&1 || apt-get install -y -qq libx11-dev libxfixes-dev libxcomposite-dev libxdamage-dev libxext-dev
mkdir -p "$WORK/usr/local/bin"
for tool in aeros-firefox aeros-ffprofile; do
  install -D -m 755 "$WIN/tools/$tool.sh" "$WORK/usr/local/bin/$tool"
done
install -D -m 755 "$WIN/tools/aeros-warm.sh" "$WORK/usr/local/sbin/aeros-warm"
# Made by tools/make-firefox-profile.sh; without it Firefox starts from nothing.
if [ -d "${FFPROFILE:-/root/aeros-ffprofile}" ]; then
  mkdir -p "$WORK/usr/share/aeros/ffprofile"
  cp -a "${FFPROFILE:-/root/aeros-ffprofile}/." "$WORK/usr/share/aeros/ffprofile/"
fi
sh "$(dirname "$0")/guest-app-list.sh" "$WORK"
for tool in install run; do
  install -D -m 755 "$WIN/tools/aeros-$tool.py" "$WORK/usr/local/bin/aeros-$tool"
done
install -D -m 755 "$WIN/tools/aeros-downloads.py" "$WORK/usr/local/sbin/aeros-downloads"
install -D -m 755 "$WIN/tools/aeros-net.sh" "$WORK/usr/local/bin/aeros-net"
gcc -O2 -Wall -o "$WORK/usr/local/bin/aeros-agent" "$WIN/tools/aeros-agent.c" -lX11 -lXfixes -lXcomposite -lXdamage -lXext
gcc -O2 -Wall -o "$WORK/usr/local/bin/aeros-mmap-test" "$WIN/tools/mmap-test.c"

# Openbox without window decorations: in seamless mode AerOS draws each
# window's frame itself, and the agent tiles the windows.
sed '0,/<\/applications>/s##<application class="*"><decor>no</decor></application></applications>#' \
  "$WORK/etc/xdg/openbox/rc.xml" > "$WORK/etc/aeros/openbox-rc.xml"

cat > "$WORK/etc/aeros/xinitrc" <<XINIT
#!/bin/sh
xrdb -merge /etc/aeros/Xresources
xsetroot -solid '#1c2b36'
openbox --config-file /etc/aeros/openbox-rc.xml &
aeros-app-entries 2>/dev/null
aeros-agent &
(for try in 1 2 3 4 5 6; do sleep 30; aeros-install audio >/dev/null 2>&1 && break; done) &
wait
XINIT
chmod 755 "$WORK/etc/aeros/xinitrc"

install -D -m 755 "$WIN/tools/aeros-share.sh" "$WORK/usr/local/sbin/aeros-share"
install -D -m 755 "$WIN/tools/aeros-space.sh" "$WORK/usr/local/sbin/aeros-space"
gcc -O2 -static -pthread -o "$WORK/usr/local/sbin/aeros-guest-bench" "$WIN/tools/guest-bench.c"

cat > "$WORK/sbin/init" <<'INIT'
#!/bin/busybox sh
BB=/bin/busybox
$BB mount -t proc proc /proc
$BB mount -t sysfs sysfs /sys
$BB mount -t devtmpfs devtmpfs /dev 2>/dev/null
$BB mkdir -p /dev/pts /dev/shm
$BB mount -t devpts devpts /dev/pts
$BB mount -t tmpfs tmpfs /dev/shm
# Scripts (Chrome's is one) expect these.
$BB ln -sfn /proc/self/fd /dev/fd
# The root disk is read-only: every directory something writes to is a tmpfs.
for d in /tmp /run /var/log /var/tmp; do
  $BB mkdir -p $d 2>/dev/null
  $BB mount -t tmpfs tmpfs $d
done
export PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin HOME=/tmp/home TERM=linux
export XDG_RUNTIME_DIR=/tmp/xdg XDG_CACHE_HOME=/tmp/cache DISPLAY=:0 LANG=C
mkdir -p $HOME $XDG_RUNTIME_DIR /tmp/.X11-unix
chmod 700 $XDG_RUNTIME_DIR; chmod 1777 /tmp/.X11-unix
echo "AEROS_LINUX_INIT_OK pid=$$"
echo "AEROS_LINUX_UNAME $(uname -a)"
echo "AEROS_LINUX_CPUS $($BB grep -c '^processor' /proc/cpuinfo)"
/usr/local/bin/aeros-mmap-test
# A RAM layer over the read-only root for the store's installs: apt writes
# into overlays on the directories it touches (gone after a reboot).
# The writable data area behind the root on the same disk (a loop device at
# an offset): the layers and the apps' home live there and so persist across boots.
DATA=""
if [ -f /etc/aeros-data-offset ] && modprobe loop 2>/dev/null; then
  read DATA_OFF < /etc/aeros-data-offset
  $BB mkdir -p /run/data
  if $BB losetup -o $DATA_OFF /dev/loop0 /dev/vda 2>/dev/null; then
    /usr/local/sbin/aeros-space check /dev/loop0
    if $BB mount -t ext4 /dev/loop0 /run/data 2>/dev/null; then
      DATA=1
      /usr/local/sbin/aeros-space grow /dev/loop0
      echo "AEROS_LINUX_DATA_OK $($BB df -k /run/data | $BB tail -n 1 | $BB tr -s ' ')"
      # Push dirty data to the disk regularly (there is no clean shutdown).
      ( while $BB sleep 10; do $BB sync; done ) &
    fi
  fi
fi
if modprobe overlay 2>/dev/null; then
  # (The root is read-only, so the layers live under /run.)
  $BB mkdir -p /run/ov
  if [ -n "$DATA" ]; then
    $BB mkdir -p /run/data/ov
    $BB mount --bind /run/data/ov /run/ov
  else
    $BB mount -t tmpfs -o size=420m tmpfs /run/ov
  fi
  # Packages put files in all of these; one that is missing here stays read-only
  # and stops their install (LibreOffice: /var/spool).
  for d in /usr /etc /var/lib /var/cache /opt /var/spool /var/mail /var/opt /var/www /var/games /srv; do
    [ -d $d ] || continue
    n=$(echo $d | $BB tr '/' '_')
    $BB mkdir -p /run/ov/$n /run/ov/$n.w
    $BB mount -t overlay overlay -o lowerdir=$d,upperdir=/run/ov/$n,workdir=/run/ov/$n.w $d 2>/dev/null
  done
  echo "AEROS_LINUX_OVERLAY_OK $($BB mount | $BB grep -c '^overlay')"
fi
# Directories X needs writable inside /var/lib (mounted after the overlay,
# which would otherwise hide them).
for d in /var/lib/xkb /var/lib/dbus; do
  $BB mkdir -p $d 2>/dev/null
  $BB mount -t tmpfs tmpfs $d
done
# AerOS's home folder for Linux apps (tools/aeros-share.sh).
[ -x /usr/local/sbin/aeros-share ] && /usr/local/sbin/aeros-share
# Notices apps a browser downloaded (tools/aeros-downloads.py).
[ -x /usr/local/sbin/aeros-downloads ] && /usr/local/sbin/aeros-downloads &
# A program hands whole pictures to the X server through its connection, which
# holds 200 KB by default: with room for one, that goes up to 2.8 times faster.
echo 33554432 > /proc/sys/net/core/wmem_default 2>/dev/null
# Big readahead on the virtio disk: demand-paging a large program (Firefox)
# otherwise turns into thousands of small requests through the emulated disk.
echo 1024 > /sys/block/vda/queue/read_ahead_kb 2>/dev/null
# SMP self-test of NMI IPIs: ask every CPU for a backtrace (the guest sends
# an NMI to the others; each prints "NMI backtrace for cpu N"). Only in the
# test that reads it: the report is hundreds of lines.
if $BB grep -qw debug /proc/cmdline && [ "$($BB grep -c '^processor' /proc/cpuinfo)" -gt 1 ]; then
  ( $BB sleep 12; echo l > /proc/sysrq-trigger ) &
fi

# Networking: virtio-net, DHCP from the host's user-mode network.
$BB ifconfig lo up
$BB hostname aeros
NIC=$(ls /sys/class/net | $BB grep -v '^lo$' | $BB head -n 1)
if [ -n "$NIC" ] && $BB ifconfig $NIC up; then
  ( $BB udhcpc -i $NIC -n -q -t 10 -T 3 -s /usr/share/udhcpc/default.script >/dev/null 2>&1 \
      && echo "AEROS_LINUX_NET_OK $NIC $($BB ifconfig $NIC | $BB grep 'inet addr' | $BB tr -s ' ')" \
      && $BB ping -c 2 -W 3 10.0.2.2 >/dev/null 2>&1 && echo "AEROS_LINUX_PING_OK gateway=10.0.2.2" ) &
fi

# Input devices: the modules Debian's initrd doesn't carry, then find the
# evdev node for each device by name (numbering depends on probe order).
modprobe evdev 2>/dev/null
modprobe psmouse 2>/dev/null
modprobe virtio_input 2>/dev/null
KBD=; MOUSE=; TABLET=
for i in 1 2 3 4 5 6 7 8 9 10 11 12; do
  for e in /sys/class/input/event*; do
    [ -e "$e" ] || continue
    n=$(cat $e/device/name 2>/dev/null)
    case "$n" in
      "AerOS Tablet") TABLET=/dev/input/$(basename $e) ;;
      *[Kk]eyboard*) KBD=/dev/input/$(basename $e) ;;
      *[Mm]ouse*) MOUSE=/dev/input/$(basename $e) ;;
    esac
  done
  [ -n "$KBD" ] && [ -n "$MOUSE" ] && { [ -n "$TABLET" ] || [ $i -ge 3 ]; } && break
  $BB sleep 1
done
echo "AEROS_LINUX_INPUT kbd=$KBD mouse=$MOUSE tablet=$TABLET"
# libinput refuses devices udev hasn't "initialized" - i.e. that have no entry
# in the udev database. There is no udevd here, so write the two entries it
# looks for (an "I:" line marks the device initialized, "E:" are properties).
mkdir -p /run/udev/data
udev_entry() {
  [ -n "$1" ] || return
  devnum=$(cat /sys/class/input/$(basename $1)/dev)
  { echo "I:1"; echo "E:ID_INPUT=1"; echo "E:$2=1"; } > /run/udev/data/c$devnum
}
udev_entry "$KBD" ID_INPUT_KEYBOARD
udev_entry "$MOUSE" ID_INPUT_MOUSE
# An absolute pointer with buttons is what udev calls a mouse (like
# VMware's); libinput then reports exact positions. GTK takes one for a
# touchscreen, which has no right button, unless its name has "pointer" in it.
udev_entry "$TABLET" ID_INPUT_MOUSE
TABLET_SECTION=; TABLET_LAYOUT=
if [ -n "$TABLET" ]; then
  TABLET_SECTION="Section \"InputDevice\"
  Identifier \"AerOS Pointer\"
  Driver \"libinput\"
  Option \"Device\" \"$TABLET\"
EndSection"
  TABLET_LAYOUT='  InputDevice "AerOS Pointer" "SendCoreEvents"'
fi
cat > /tmp/xorg.conf <<XCONF
Section "ServerFlags"
  Option "AutoAddDevices" "false"
  Option "DontVTSwitch" "true"
EndSection
Section "InputDevice"
  Identifier "Keyboard0"
  Driver "libinput"
  Option "Device" "$KBD"
EndSection
Section "InputDevice"
  Identifier "Mouse0"
  Driver "libinput"
  Option "Device" "$MOUSE"
  Option "AccelProfile" "flat"
  Option "AccelSpeed" "0"
EndSection
$TABLET_SECTION
Section "Device"
  Identifier "Framebuffer"
  Driver "fbdev"
  Option "fbdev" "/dev/fb0"
EndSection
Section "Screen"
  Identifier "Screen0"
  Device "Framebuffer"
EndSection
Section "ServerLayout"
  Identifier "Layout0"
  Screen "Screen0"
  InputDevice "Keyboard0" "CoreKeyboard"
  InputDevice "Mouse0" "CorePointer"
$TABLET_LAYOUT
EndSection
XCONF

# Default window size for NetSurf so several apps fit on the small guest screen.
mkdir -p $HOME/.netsurf $HOME/.config/netsurf
printf 'window_width:480\nwindow_height:430\nwindow_x:0\nwindow_y:0\n' > $HOME/.netsurf/Choices
cp $HOME/.netsurf/Choices $HOME/.config/netsurf/Choices

# The graphical session goes on the framebuffer console (VT 1).
setsid -c xinit /etc/aeros/xinitrc -- /usr/bin/Xorg :0 vt1 -config /tmp/xorg.conf \
  -logfile /tmp/Xorg.log -nolisten tcp -noreset -novtswitch -keeptty \
  </dev/tty1 >/tmp/xinit.log 2>&1 &
( for i in $(seq 1 90); do
    [ -S /tmp/.X11-unix/X0 ] && { echo "AEROS_LINUX_X_OK"; break; }
    $BB sleep 1
  done
  # Each session program is waited for (up to 40 s) instead of sampled once:
  # on a busy or slow start they come up seconds apart.
  for app in openbox aeros-agent; do
    for i in $(seq 1 40); do
      $BB pidof $app >/dev/null 2>&1 && { echo "AEROS_LINUX_APP_OK $app"; break; }
      $BB sleep 1
    done
  done
  echo "AEROS_LINUX_XINPUT_LOG:"
  $BB grep -a -i -E 'Mouse0|Keyboard0|libinput|/dev/input|event[0-9]' /tmp/Xorg.log | $BB tail -n 14 | $BB cut -c1-200 ) &

# The apps' files, read in before anyone asks for them (tools/aeros-warm.sh).
[ -x /usr/local/sbin/aeros-warm ] && /usr/local/sbin/aeros-warm &

# Status heartbeat on the serial console: which session processes are alive
# and the newest X errors (debugging aid; the desktop has no serial shell).
( while :; do
    $BB sleep 20
    echo "AEROS_LINUX_STATUS pids: $($BB pidof Xorg openbox xterm aeros-agent firefox-esr firefox-bin aeros-web WebKitWebProcess | $BB tr '\n' ' ') mem: $($BB grep -E 'MemAvailable' /proc/meminfo | $BB tr -s ' ') $($BB awk '/^Tcp: [0-9]/ {print "tcp_in=" $11 " tcp_sent_again=" $13}' /proc/net/snmp)"
    $BB tail -n 4 /tmp/aeros-spawn.log 2>/dev/null | $BB cut -c1-160
    $BB tail -n 3 /tmp/aeros-install.log 2>/dev/null | $BB cut -c1-160
    $BB grep -a '(EE)' /tmp/Xorg.log 2>/dev/null | $BB tail -n 2
    $BB tail -n 2 /tmp/xinit.log 2>/dev/null
    $BB grep -E 'i8042' /proc/interrupts 2>/dev/null | $BB tr -s ' '
  done ) &

# How fast the virtual hardware is (tools/guest-bench.c), once, when the
# start is over: four lines for GUEST.LOG.
[ -x /usr/local/sbin/aeros-guest-bench ] && ( $BB sleep 45; /usr/local/sbin/aeros-guest-bench ) &

echo "Welcome to Linux inside AerOS"
# A root shell stays on the serial console for debugging.
exec /bin/sh </dev/console >/dev/console 2>&1
INIT
chmod 755 "$WORK/sbin/init"

# ---- slim down -------------------------------------------------------------
# Drop Mesa's software-GL stack (LLVM, gallium, z3 - hundreds of MB pulled in
# by Xorg's GL dependencies) and Ghostscript: X runs on plain fbdev and
# nothing here uses OpenGL. Then make sure the programs we start still
# resolve every library.
LIBDIR="$WORK/usr/lib/x86_64-linux-gnu"
# (AerOS's browser renders through EGL, so the FULL image keeps Mesa.)
if [ -z "${FULL:-}" ]; then
  rm -f "$LIBDIR"/libLLVM* "$LIBDIR"/libgallium* "$LIBDIR"/libz3*
  rm -rf "$LIBDIR/dri"
fi
rm -f "$LIBDIR"/libgs.so*
for b in usr/local/bin/aeros-agent usr/lib/xorg/Xorg usr/bin/xterm usr/bin/openbox usr/bin/xinit $( [ -n "${FULL:-}" ] && echo usr/lib/firefox-esr/firefox-esr || echo usr/bin/netsurf-gtk ); do
  chroot "$WORK" ldd "/$b" 2>&1 | grep 'not found' | sed "s|^|MISSING for $b: |" || true
done

chroot "$WORK" fc-cache -f
chroot "$WORK" apt-get clean
rm -rf "$WORK"/var/lib/apt/lists/* "$WORK"/usr/share/doc/* "$WORK"/usr/share/man/* \
       "$WORK"/usr/share/info/* "$WORK"/var/cache/apt/* "$WORK"/var/log/*
bash "$WIN/tools/guest-looks.sh" "$WORK"
bash "$WIN/tools/guest-terminal.sh" "$WORK"
find "$WORK"/usr/share/locale -mindepth 1 -maxdepth 1 ! -name 'en*' -exec rm -rf {} + 2>/dev/null || true

umount "$WORK/dev" "$WORK/proc" 2>/dev/null || true
if [ -n "${FULL:-}" ]; then
  bash "$WIN/tools/guest-base.sh" "$WORK"
  bash "$WIN/tools/guest-web.sh" "$WORK"
fi
# Mount points the read-only root needs, and the console nodes the kernel opens
# for PID 1 before devtmpfs exists.
mkdir -p "$WORK"/{tmp,run,var/log,var/tmp,var/spool,var/mail,var/opt,var/www,var/games,srv,var/lib/xkb,var/lib/dbus,dev/pts,dev/shm,proc,sys}
for node in "console c 5 1 600" "null c 1 3 666" "tty1 c 4 1 620"; do
  set -- $node
  [ -e "$WORK/dev/$1" ] || mknod -m "$5" "$WORK/dev/$1" $2 $3 $4
done
du -sm "$WORK"

OUT="$WIN/build/$OUT_NAME"
IMG="${WORK}.img"
rm -f "$IMG"
truncate -s "${SIZE_MB}M" "$IMG"
echo $((SIZE_MB * 1048576)) > "$WORK/etc/aeros-data-offset"
mkfs.ext4 -q -F -m 0 -O ^has_journal -L aeros-root -d "$WORK" "$IMG"
if [ -n "${FULL:-}" ]; then
  # A writable data area after the read-only root (ext4, mounted by the guest
  # through a loop device): the store's installs live there and persist.
  DATA_MB=${DATA_MB:-15360}
  DATA="${WORK}.data"
  rm -f "$DATA"
  truncate -s "${DATA_MB}M" "$DATA"
  mkfs.ext4 -q -F -m 0 -O ^has_journal -E lazy_itable_init=1 -L aeros-data "$DATA"
  dd if="$DATA" of="$IMG" bs=1M seek="$SIZE_MB" conv=notrunc,sparse status=none
  rm -f "$DATA"
fi
cp --sparse=always -f "$IMG" "$OUT"
ls -la "$OUT"
