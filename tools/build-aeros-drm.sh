#!/bin/bash
# Builds the guest's graphics driver (tools/aeros-drm) for its Debian kernel.
set -e
WIN=$(cd "$(dirname "$0")/.." && pwd)
KVER=${KVER:-6.12.107+deb13-amd64}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
for file in aeros_drm.c Makefile; do tr -d '\r' < "$WIN/tools/aeros-drm/$file" > "$WORK/$file"; done
make -C "/lib/modules/$KVER/build" M="$WORK" modules
xz -kf --check=crc32 "$WORK/aeros_drm.ko"
cp "$WORK/aeros_drm.ko.xz" "$WIN/build/aeros_drm.ko.xz"
