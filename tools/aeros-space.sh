#!/bin/sh
# The app area of the Linux disk at the start (called by /sbin/init, which
# tools/guest-space.sh sets up):
#   aeros-space check DEVICE   mends what a hard power-off left behind
#   aeros-space grow DEVICE    uses the room AerOS joined to the disk
DEVICE=$2
last() { printf '%s' "$1" | tail -n 1 | cut -c 1-160; }
# Whether the whole file system is there: with one of AerOS's LINUXnn.IMG
# files missing it is longer than the disk, and "mending" would destroy it.
whole() {
  HEAD=$(/usr/sbin/dumpe2fs -h "$DEVICE" 2>/dev/null)
  BLOCKS=$(printf '%s\n' "$HEAD" | sed -n 's/^Block count: *\([0-9]*\)$/\1/p')
  SIZE=$(printf '%s\n' "$HEAD" | sed -n 's/^Block size: *\([0-9]*\)$/\1/p')
  HAVE=$(/bin/busybox blockdev --getsize64 "$DEVICE")
  # A superblock nobody can read is e2fsck's work (it finds the spare one).
  [ -z "$BLOCKS" ] || [ -z "$SIZE" ] || [ $((BLOCKS * SIZE)) -le "$HAVE" ]
}
case $1 in
check)
  if ! whole; then
    echo "AEROS_LINUX_DATA_CHECK result=skipped the disk is shorter than its file system"
    exit 0
  fi
  SAID=$(/usr/sbin/e2fsck -p "$DEVICE" 2>&1); RESULT=$?
  echo "AEROS_LINUX_DATA_CHECK result=$RESULT $(last "$SAID")"
  # 4: errors it doesn't mend by itself. What it can't place goes to
  # lost+found; writing on over the errors would lose more.
  if [ $((RESULT & 4)) != 0 ]; then
    SAID=$(/usr/sbin/e2fsck -fy "$DEVICE" 2>&1); RESULT=$?
    echo "AEROS_LINUX_DATA_MENDED result=$RESULT $(last "$SAID")"
  fi
  ;;
grow)
  SAID=$(/usr/sbin/resize2fs "$DEVICE" 2>&1); RESULT=$?
  echo "AEROS_LINUX_DATA_GROW result=$RESULT $(last "$SAID")"
  ;;
esac
exit 0
