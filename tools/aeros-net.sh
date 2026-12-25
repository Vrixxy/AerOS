#!/bin/busybox sh
# Gives Linux the network address AerOS holds (it shares AerOS's network card
# instead of asking the router itself). One program, so that its steps can't
# overtake each other or those of the run before. Installed as
# /usr/local/bin/aeros-net.
#
#   aeros-net ADDRESS/PREFIX GATEWAY DNS
BB=/bin/busybox
exec 9>/run/aeros-net.lock
flock 9
NIC=$($BB ls /sys/class/net | $BB grep -v '^lo$' | $BB head -n 1)
[ -n "$NIC" ] && [ $# = 3 ] || exit 1
$BB killall udhcpc 2>/dev/null
$BB ip link set "$NIC" up
$BB ip addr flush dev "$NIC"
$BB ip addr add "$1" dev "$NIC"
$BB ip route add default via "$2"
echo "nameserver $3" > /run/resolv.conf
echo "AEROS_LINUX_NET_SET $NIC" > /dev/console
