#!/bin/busybox sh
# Tells AerOS which program is playing sound: a line on the console each
# time that changes, which the hypervisor reads (AEROS_LINUX_AUDIO app=NAME,
# empty when nothing plays; the first of up to four playing streams).
# Installed as /usr/local/sbin/aeros-audio-watch by tools/add-sound.sh.
BB=/bin/busybox
last=none
while $BB sleep 1; do
  app=
  for status in /proc/asound/card0/pcm0p/sub*/status; do
    if $BB grep -q RUNNING "$status" 2>/dev/null; then
      pid=$($BB awk '/owner_pid/ {print $3}' "$status")
      [ -n "$pid" ] && app=$($BB basename "$($BB readlink /proc/$pid/exe 2>/dev/null)" 2>/dev/null)
      [ -n "$app" ] && break
    fi
  done
  if [ "$app" != "$last" ]; then
    echo "AEROS_LINUX_AUDIO app=$app"
    last=$app
  fi
done
