#!/bin/bash
# Adds AerOS's browser (tools/aeros-web.c) to the Linux guest's root, with
# WebKitGTK from Debian's security archive in place of the engine AerOS used
# to build itself. Run after guest-base.sh, as root in WSL Debian (same release
# as the guest) with gcc and libwebkit2gtk-4.1-dev. Safe to run again.
#
#   bash tools/guest-web.sh ROOT-DIRECTORY
set -euo pipefail
ROOT=${1:?root directory}
WIN=$(cd "$(dirname "$0")/.." && pwd)
PLUGINS=usr/lib/x86_64-linux-gnu/gstreamer-1.0
in_root() { DEBIAN_FRONTEND=noninteractive LC_ALL=C chroot "$ROOT" "$@"; }
NEED=()
# Of gstreamer1.0-plugins-bad, with its hundred plugins and what they pull in,
# only those the engine asks for: streamed film, Opus sound and subtitles.
PARTS="videoparsersbad opusparse subenc"
lacking() { for part in $PARTS; do [ -f "$ROOT/$PLUGINS/libgst$part.so" ] || echo "$part"; done; }
# Films are H.264 and AAC on most sites: that is what -libav is for.
for package in libwebkit2gtk-4.1-0 gstreamer1.0-libav gstreamer1.0-alsa libgstreamer-plugins-bad1.0-0 glib-networking bubblewrap xdg-dbus-proxy; do
  in_root dpkg -s $package >/dev/null 2>&1 || NEED+=($package)
done
LISTS=$(mktemp -d)
trap 'umount "$ROOT/run" "$ROOT/proc" "$ROOT/dev/pts" "$ROOT/dev" 2>/dev/null || true; rm -rf "$LISTS"' EXIT
if [ ${#NEED[@]} -gt 0 ] || [ -n "$(lacking)" ]; then
  mount --bind /dev "$ROOT/dev"
  mount --bind /dev/pts "$ROOT/dev/pts"
  mount -t proc proc "$ROOT/proc"
  mount -t tmpfs tmpfs "$ROOT/run"
  cp /etc/resolv.conf "$ROOT/run/resolv.conf"
  in_root apt-get update -qq
  # What is downloaded stays out of the root: there is little room to spare.
  mkdir -p "$ROOT/run/archives/partial"
  [ ${#NEED[@]} -eq 0 ] ||
    in_root apt-get install -y -qq --no-install-recommends -o Dir::Cache::archives=/run/archives "${NEED[@]}"
  in_root sh -c 'mkdir -p /run/bad && cd /run/bad && apt-get download -qq gstreamer1.0-plugins-bad && dpkg-deb -x *.deb .'
  for part in $PARTS; do cp "$ROOT/run/bad/$PLUGINS/libgst$part.so" "$ROOT/$PLUGINS/"; done
  in_root apt-get clean
  rm -rf "$ROOT"/var/lib/apt/lists/* "$ROOT"/var/log/apt "$ROOT"/var/log/dpkg.log
  umount "$ROOT/run" "$ROOT/proc" "$ROOT/dev/pts" "$ROOT/dev"
fi
for file in "$ROOT/$PLUGINS"/*.so; do
  if in_root ldd "/$PLUGINS/${file##*/}" | grep "not found"; then echo "${file##*/} misses a part"; exit 1; fi
done
# shellcheck disable=SC2046
gcc -O2 -Wall -s -o "$ROOT/usr/local/bin/aeros-web" "$WIN/tools/aeros-web.c" \
  $(pkg-config --cflags --libs webkit2gtk-4.1) -lm
install -D -m 644 "$WIN/tools/aeros-web.desktop" "$ROOT/usr/share/applications/aeros-web.desktop"
install -D -m 644 "$WIN/tools/aeros-web-pages.desktop" "$ROOT/usr/share/applications/aeros-web-pages.desktop"
install -D -m 755 "$WIN/tools/aeros-run.py" "$ROOT/usr/local/bin/aeros-run"
install -D -m 755 "$WIN/tools/aeros-warm.sh" "$ROOT/usr/local/sbin/aeros-warm"
# The ad lists: EasyList and EasyPrivacy as Debian ships them for uBlock
# Origin. Only the lists are taken, under their CC BY-SA 3.0 licence.
(cd "$LISTS" && apt-get download -qq webext-ublock-origin-chromium 2>/dev/null && dpkg-deb -x ./*.deb x)
EASY=$LISTS/x/usr/share/chromium/extensions/ublock-origin/assets/thirdparties/easylist
mkdir -p "$ROOT/usr/share/aeros/web-filters"
python3 -I "$WIN/tools/web-filters.py" "$LISTS/rules.json" "$EASY/easylist.txt" "$EASY/easyprivacy.txt"
gzip -9 -n < "$LISTS/rules.json" > "$ROOT/usr/share/aeros/web-filters/rules.json.gz"
# The browser makes its filter again when this date changes.
touch -r "$EASY/easylist.txt" "$ROOT/usr/share/aeros/web-filters/rules.json.gz"
cat > "$ROOT/usr/share/aeros/web-filters/LICENSE" <<'TEXT'
rules.json.gz is made from EasyList and EasyPrivacy, (c) The EasyList authors
(https://easylist.to/), used under the Creative Commons Attribution-ShareAlike
3.0 Unported licence (https://creativecommons.org/licenses/by-sa/3.0/) and
offered under the same one. It was put into another form by
tools/web-filters.py of AerOS; rules that form has no words for are left out.
TEXT
chmod -R a+rX "$ROOT/usr/share/aeros/web-filters"
MISSING=$(chroot "$ROOT" ldd /usr/local/bin/aeros-web | grep 'not found' || true)
[ -z "$MISSING" ] || { echo "$MISSING"; exit 1; }
in_root dpkg-query -W -f '${Package} ${Version}\n' libwebkit2gtk-4.1-0
