#!/bin/bash
# Adds to the Linux guest's root: the music island's helper
# (tools/aeros-media.c) and the system message bus that apps built on Chrome
# look for every few seconds. Run as root in WSL Debian (same release as the
# guest) with gcc, libglib2.0-dev and libgdk-pixbuf-2.0-dev. Safe to run again.
#
#   bash tools/guest-media.sh ROOT-DIRECTORY
set -euo pipefail
ROOT=${1:?root directory}
WIN=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck disable=SC2046
gcc -O2 -Wall -s -o "$ROOT/usr/local/bin/aeros-media" "$WIN/tools/aeros-media.c" \
  $(pkg-config --cflags --libs gio-2.0 gdk-pixbuf-2.0)
install -D -m 755 "$WIN/tools/aeros-run.py" "$ROOT/usr/local/bin/aeros-run"
install -D -m 755 "$WIN/tools/aeros-terminal.sh" "$ROOT/usr/local/bin/aeros-terminal"
install -D -m 755 "$WIN/tools/aeros-ffprofile.sh" "$ROOT/usr/local/bin/aeros-ffprofile"
grep -q '^messagebus:' "$ROOT/etc/passwd" ||
  echo 'messagebus:x:100:101::/nonexistent:/usr/sbin/nologin' >> "$ROOT/etc/passwd"
grep -q '^messagebus:' "$ROOT/etc/group" || echo 'messagebus:x:101:' >> "$ROOT/etc/group"
mkdir -p "$ROOT/usr/share/aeros"
cat > "$ROOT/usr/share/aeros/system-bus.conf" <<'CONF'
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>system</type>
  <user>messagebus</user>
  <fork/>
  <listen>unix:path=/run/dbus/system_bus_socket</listen>
  <auth>EXTERNAL</auth>
  <!-- Anybody may ask; only a service with its own rule may answer to a name. -->
  <policy context="default">
    <allow user="*"/>
    <deny own="*"/>
    <deny send_type="method_call"/>
    <allow send_type="signal"/>
    <allow send_requested_reply="true" send_type="method_return"/>
    <allow send_requested_reply="true" send_type="error"/>
    <allow receive_type="method_call"/>
    <allow receive_type="method_return"/>
    <allow receive_type="error"/>
    <allow receive_type="signal"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Introspectable"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Properties"/>
  </policy>
  <includedir>/usr/share/dbus-1/system.d</includedir>
</busconfig>
CONF
grep -q system-bus.conf "$ROOT/sbin/init" ||
  sed -i 's|^# AerOS.s home folder for Linux apps (tools/aeros-share.sh).$|# The system message bus (tools/guest-media.sh).\n[ -f /usr/share/aeros/system-bus.conf ] \&\& { $BB mkdir -p /run/dbus; dbus-daemon --config-file=/usr/share/aeros/system-bus.conf; }\n&|' "$ROOT/sbin/init"
grep -A1 'system message bus' "$ROOT/sbin/init"
