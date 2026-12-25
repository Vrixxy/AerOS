#!/bin/bash
# Brings the Linux guest's root up to date with Debian's security fixes and
# makes it take them in future (`apt upgrade`), makes room, and adds the step
# that keeps the user's list of packages right (tools/aeros-base.py). Run as
# root in WSL Debian. Safe to run again.
#
#   bash tools/guest-base.sh ROOT-DIRECTORY
set -euo pipefail
ROOT=${1:?root directory}
WIN=$(cd "$(dirname "$0")/.." && pwd)
in_root() { DEBIAN_FRONTEND=noninteractive LC_ALL=C chroot "$ROOT" "$@"; }
bash "$WIN/tools/guest-packages.sh" "$ROOT"
cat > "$ROOT/etc/apt/sources.list.d/security.list" <<'LIST'
deb http://deb.debian.org/debian-security trixie-security main
deb http://deb.debian.org/debian trixie-updates main
LIST
# The apps here speak English (LANG=C.UTF-8): translations and manuals of the
# packages' makers only take room, in packages added later as well.
cat > "$ROOT/etc/dpkg/dpkg.cfg.d/aeros" <<'CONF'
path-exclude=/usr/share/locale/*
path-include=/usr/share/locale/locale.alias
path-exclude=/usr/share/doc/*
path-include=/usr/share/doc/*/copyright
path-exclude=/usr/share/man/*
CONF
find "$ROOT/usr/share/locale" -mindepth 1 -maxdepth 1 -type d -exec rm -rf {} +
find "$ROOT/usr/share/man" -mindepth 1 -delete
find "$ROOT/usr/share/doc" ! -type d ! -name copyright -delete
find "$ROOT/usr/share/doc" -mindepth 1 -type d -empty -delete
trap 'umount "$ROOT/run" "$ROOT/proc" "$ROOT/dev/pts" "$ROOT/dev" 2>/dev/null || true' EXIT
mount --bind /dev "$ROOT/dev"
mount --bind /dev/pts "$ROOT/dev/pts"
mount -t proc proc "$ROOT/proc"
mount -t tmpfs tmpfs "$ROOT/run"
cp /etc/resolv.conf "$ROOT/run/resolv.conf"
mkdir -p "$ROOT/run/archives/partial"
# The engine and the small browser from before tools/aeros-web.c.
for package in cog libwpewebkit-2.0-1 libwpebackend-fdo-1.0-1 libwpe-1.0-1 netsurf-gtk netsurf-common; do
  if in_root dpkg -s $package >/dev/null 2>&1; then in_root dpkg --purge $package; fi
done
rm -f "$ROOT/usr/local/bin/aeros-webkit"
# xrdb asks for a C preprocessor, 35 MB of it, and is called without one here.
# An empty package stands in; a compiler installed later brings the real one.
if in_root dpkg -s cpp-14 >/dev/null 2>&1; then
  sed -i 's/^xrdb -merge /xrdb -nocpp -merge /' "$ROOT/etc/aeros/xinitrc"
  mkdir -p "$ROOT/run/cpp/DEBIAN"
  printf '%s\n' 'Package: cpp' 'Version: 4:14.2.0-1~aeros1' 'Architecture: amd64' 'Maintainer: AerOS' \
    'Description: stands in for the C preprocessor, which xrdb is not given here' > "$ROOT/run/cpp/DEBIAN/control"
  in_root dpkg-deb -b /run/cpp /run/cpp.deb
  in_root dpkg -i --force-downgrade /run/cpp.deb
  in_root dpkg --purge cpp-14 cpp-14-x86-64-linux-gnu cpp-x86-64-linux-gnu
fi
in_root apt-get update -qq
in_root apt-get autoremove -y -qq --purge
in_root apt-mark hold cpp >/dev/null
in_root apt-get upgrade -y -qq --no-install-recommends -o Dir::Cache::archives=/run/archives \
  -o Dpkg::Options::=--force-confold
in_root apt-get clean
rm -rf "$ROOT"/var/lib/apt/lists/* "$ROOT"/var/log/apt "$ROOT"/var/log/dpkg.log
in_root apt-mark unhold cpp >/dev/null
LEFT=$(in_root dpkg --audit)
[ -z "$LEFT" ] || { echo "$LEFT"; exit 1; }
in_root dpkg-query -W -f '${Package} ${Version}\n' firefox-esr libssl3t64
