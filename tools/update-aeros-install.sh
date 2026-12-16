#!/bin/bash
# Puts the current store installer (tools/aeros-install.sh) into an existing
# Linux guest root image without rebuilding it. Only the read-only root is
# touched. Run as root in WSL Debian:
#
#   bash tools/update-aeros-install.sh /mnt/c/.../root-image
set -euo pipefail
IMAGE=$1
WIN=$(cd "$(dirname "$0")/.." && pwd)
ROOT=/mnt/aeros-install-root
mkdir -p "$ROOT"
mount -o loop "$IMAGE" "$ROOT"
trap 'umount "$ROOT" 2>/dev/null || true' EXIT
install -D -m 755 "$WIN/tools/aeros-install.sh" "$ROOT/usr/local/bin/aeros-install"
cmp "$WIN/tools/aeros-install.sh" "$ROOT/usr/local/bin/aeros-install"
ls -la "$ROOT/usr/local/bin/aeros-install"
