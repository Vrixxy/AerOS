# Makes build/aero-disk.img for tools/live-aero.ps1, in WSL as root: one disk with an
# AerOS partition and a data partition holding the model from build/models in parts.
# Needs dosfstools, mtools and gdisk.
set -e
cd "$(dirname "$0")/../build"
I=aero-disk.img; M=models; G=gemma-4-E4B-it-Q4_0.gguf
rm -f $I; truncate -s 7G $I
sgdisk -n 1:2048:+256M -t 1:EF00 -n 2:0:+6600M -t 2:0700 -u 2:73099294-70D3-4387-A53F-E782423A9F1A $I >/dev/null
P=$(sgdisk -i 2 $I | awk '/First sector/{print $3}'); S=$(sgdisk -i 2 $I | awk '/Partition size/{print $3}')
mkfs.vfat -F 32 -s 1 -h 2048 -n AEROS --offset 2048 $I 262144 >/dev/null
mkfs.vfat -F 32 -s 64 -n AERODATA -h $P --offset $P $I $((S/2)) >/dev/null
python3 - <<'P'
import uuid;open('/tmp/DATAPART.DAT','wb').write(b'AERODP01'+uuid.UUID('73099294-70d3-4387-a53f-e782423a9f1a').bytes_le)
P
E=$I@@$((2048*512)); D=$I@@$((P*512))
mmd -i $E ::/EFI ::/EFI/BOOT; mcopy -i $E /tmp/DATAPART.DAT ::/
mmd -i $D ::/aero
for n in 0 1 2; do dd if=$M/$G of=/tmp/part bs=64M skip=$((n*32)) count=32 status=none; mcopy -i $D /tmp/part ::/aero/$G.00$n; done; rm /tmp/part
mcopy -i $D $M/mtp-$G $M/$G.prompt ::/aero/
mdir -i $D ::/aero; mdir -i $E ::/; echo data_lba=$P
