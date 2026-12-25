#!/bin/sh
# Reads the apps' files into memory once the Linux session runs, so the first
# app doesn't wait for the disk, then says so: AerOS's loading screen waits
# for that line (30 seconds at most). Installed as /usr/local/sbin/aeros-warm.
n=0
until pidof aeros-agent >/dev/null || [ $n -ge 200 ]; do sleep 0.1; n=$((n + 1)); done
aeros-ffprofile &
read_in() {
  [ -x "$1" ] || return
  cat "$1" $(ldd "$1" 2>/dev/null | awk '/=>/ {print $3}') >/dev/null 2>&1
}
cat /usr/lib/firefox-esr/*.so /usr/lib/firefox-esr/omni.ja /usr/lib/firefox-esr/browser/omni.ja >/dev/null 2>&1 &
read_in /usr/lib/firefox-esr/firefox-esr
read_in /usr/lib/firefox-esr/libxul.so
read_in /usr/bin/xterm
read_in /usr/local/bin/aeros-web
cat /usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKit* >/dev/null 2>&1
wait
echo "AEROS_LINUX_LOADED"
# The browser's ad filter: half a minute of work, once for each new list.
[ -x /usr/local/bin/aeros-web ] && exec nice -n 15 aeros-run aeros-web.desktop --prepare >/dev/null 2>&1
