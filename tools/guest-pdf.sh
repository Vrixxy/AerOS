#!/bin/bash
# Adds the PDF viewer (tools/aeros-pdf.c) to the Linux guest's root, with
# Poppler and qpdf from Debian. Run as root in WSL Debian (same release as the
# guest) with gcc, libgtk-3-dev, libpoppler-glib-dev and libqpdf-dev. Safe to run again.
#
#   bash tools/guest-pdf.sh ROOT-DIRECTORY
set -euo pipefail
ROOT=${1:?root directory}
WIN=$(cd "$(dirname "$0")/.." && pwd)
NEED=()
for package in libpoppler-glib8t64 qpdf; do
  chroot "$ROOT" dpkg -s $package >/dev/null 2>&1 || NEED+=($package)
done
if [ ${#NEED[@]} -gt 0 ]; then
  mount --bind /dev "$ROOT/dev"
  mount -t proc proc "$ROOT/proc"
  mount -t tmpfs tmpfs "$ROOT/run"
  trap 'umount "$ROOT/run" "$ROOT/proc" "$ROOT/dev" 2>/dev/null || true' EXIT
  cp /etc/resolv.conf "$ROOT/run/resolv.conf"
  chroot "$ROOT" apt-get update -qq
  DEBIAN_FRONTEND=noninteractive chroot "$ROOT" apt-get install -y -qq "${NEED[@]}"
  chroot "$ROOT" apt-get clean
  rm -rf "$ROOT"/var/lib/apt/lists/* "$ROOT"/var/log/apt "$ROOT"/var/log/dpkg.log
  umount "$ROOT/run" "$ROOT/proc" "$ROOT/dev"
  trap - EXIT
fi
# shellcheck disable=SC2046
gcc -O2 -Wall -s -o "$ROOT/usr/local/bin/aeros-pdf" "$WIN/tools/aeros-pdf.c" \
  $(pkg-config --cflags --libs gtk+-3.0 poppler-glib libqpdf) -lm
install -D -m 644 "$WIN/tools/aeros-pdf.desktop" "$ROOT/usr/share/applications/aeros-pdf.desktop"
MISSING=$(chroot "$ROOT" ldd /usr/local/bin/aeros-pdf | grep 'not found' || true)
[ -z "$MISSING" ] || { echo "$MISSING"; exit 1; }
chroot "$ROOT" qpdf --version | head -1
