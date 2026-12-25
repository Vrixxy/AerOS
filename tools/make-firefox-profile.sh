#!/bin/bash
# Makes Firefox's prepared profile for AerOS's Linux: starts Firefox once in
# a virtual machine on the given guest image, waits until it has filled its
# databases, and keeps the result without anything that names or places a
# user. Needs qemu-system-x86 with KVM and a network. Run as root in WSL
# Debian:
#
#   bash tools/make-firefox-profile.sh ROOT-IMAGE [OUT-DIRECTORY]
set -euo pipefail
WIN=$(cd "$(dirname "$0")/.." && pwd)
IMAGE=$(realpath "$1")
OUT=${2:-/root/aeros-ffprofile}
DIR=$(mktemp -d)
trap 'kill "${VM:-}" 2>/dev/null || true; rm -rf "$DIR"' EXIT
cd "$DIR"
truncate -s 300M out.img
mkfifo in.in in.out
qemu-system-x86_64 -machine q35,accel=kvm -cpu host -smp 4 -m 4000 \
  -kernel "$WIN/build/esp/VMLINUZ" -initrd "$WIN/build/INITRD-fast" \
  -append "console=ttyS0,115200 loglevel=4 vga=0x344 root=/dev/vda ro rootwait" \
  -drive "format=raw,file=$IMAGE,if=virtio,snapshot=on" -drive format=raw,file=out.img,if=virtio \
  -nic user,model=virtio-net-pci -vga std -display none -serial pipe:in -no-reboot &
VM=$!
exec 3>in.in
timeout 120 grep -am1 'APP_OK openbox' in.out
cat >&3 <<'GUEST'
export DISPLAY=:0
rm -rf /tmp/home/ffprofile; mkdir -p /tmp/home/ffprofile.keep
mv /usr/share/aeros/ffprofile /tmp/home/ffprofile.keep/ 2>/dev/null
cat > /tmp/fill.py <<'FILL'
# Firefox is done when it has been quiet for 8 seconds; it then has to quit
# by itself, or its databases are only half written.
import os, signal, subprocess, sys, time
def running():
    found = subprocess.run(['pidof', 'firefox-esr'], capture_output=True, text=True)
    return sorted(int(pid) for pid in found.stdout.split())
def ticks():
    used = 0
    for pid in running():
        try:
            fields = open(f'/proc/{pid}/stat').read().rsplit(')', 1)[1].split()
            used += int(fields[11]) + int(fields[12])
        except OSError:
            pass
    return used
app = subprocess.Popen(['aeros-firefox'], stdout=open('/tmp/ff.log', 'w'), stderr=subprocess.STDOUT)
start = time.monotonic(); last = quiet = 0
while time.monotonic() - start < 170:
    time.sleep(1)
    now = ticks(); quiet = quiet + 1 if now - last < 15 else 0; last = now
    if time.monotonic() - start > 75 and quiet >= 8:
        break
pids = running()
if not pids:
    sys.exit('PROFILE_FAILED: Firefox is not running')
os.kill(pids[0], signal.SIGTERM)
try:
    app.wait(60)
except subprocess.TimeoutExpired:
    sys.exit('PROFILE_FAILED: Firefox did not quit')
FILL
python3 /tmp/fill.py 2>&1 && cd /tmp/home/ffprofile || exec sleep 1000
rm -rf .parentlock lock cache2 crashes minidumps datareporting thumbnails saved-telemetry-pings \
  sessionstore-backups sessionCheckpoints.json sessionstore.jsonlz4 activity-stream.* \
  AlternateServices.bin SiteSecurityServiceState.bin cookies.sqlite* key4.db* cert9.db* pkcs11.txt \
  broadcast-listeners.json bounce-tracking-protection.sqlite* permissions.sqlite* \
  content-prefs.sqlite* user.js times.json xulstore.json 93f0734d.sqlite* logins.db*
grep -viE 'client_?id|impressionId|region|profileGroup|uuid|nimbus|normandy|telemetry|user_id|sync\.|push|contextual-services|country|geo|ProfileID|storeID' prefs.js > p2; mv p2 prefs.js
tar cf /dev/vdb . && sync && echo PROFILE_WRITTEN
GUEST
timeout 400 grep -aEm1 '^PROFILE_(WRITTEN|FAILED)' in.out | tee said
grep -q WRITTEN said
rm -rf "$OUT"
mkdir -p "$OUT"
tar xf out.img -C "$OUT"
chown -R root:root "$OUT"
du -sh "$OUT"
