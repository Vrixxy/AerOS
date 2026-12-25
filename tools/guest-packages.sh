#!/bin/bash
# The step of the Linux guest's start that adds the system accounts a new image
# needs to the user's older copy of the lists (tools/aeros-base.py). Safe to
# run again.
#
#   bash tools/guest-packages.sh ROOT-DIRECTORY
set -euo pipefail
ROOT=${1:?root directory}
WIN=$(cd "$(dirname "$0")/.." && pwd)
INIT=$ROOT/sbin/init
install -D -m 755 "$WIN/tools/aeros-base.py" "$ROOT/usr/local/sbin/aeros-base"
# What earlier versions of this step put there.
sed -i '/^\$BB cp \/var\/lib\/dpkg\/status \/run\/image-packages$/d; /^\$BB mkdir -p \/run\/image-accounts /d; /^# A new image under the apps the user installed/,/^fi$/d' "$INIT"
# The image's own lists, seen before the user's layer covers them, and compared once for each new image.
sed -i 's|^if modprobe overlay 2>/dev/null; then$|$BB mkdir -p /run/image-accounts \&\& $BB cp /etc/passwd /etc/group /run/image-accounts/\n&|' "$INIT"
sed -i 's|^# Directories X needs writable inside /var/lib (mounted after the overlay,$|# A new image under the apps the user installed (tools/aeros-base.py).\nSUM=$($BB cat /run/image-accounts/passwd /run/image-accounts/group \| $BB md5sum)\nif [ -n "$DATA" ] \&\& [ "$($BB cat /run/data/accounts-sum 2>/dev/null)" != "$SUM" ]; then\n  /usr/local/sbin/aeros-base accounts /run/image-accounts \&\& echo "$SUM" > /run/data/accounts-sum\nfi\n&|' "$INIT"
[ "$(grep -c 'image-accounts' "$INIT")" = 3 ] && ! grep -q 'image-packages' "$INIT"
sh -n "$INIT"
