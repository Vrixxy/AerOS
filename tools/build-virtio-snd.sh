#!/bin/bash
# Builds the Linux guest's virtio sound driver (virtio_snd.ko) for its Debian
# kernel with one upstream fix backported: Linux 6.12 kept the fill level of
# a half-sent period across a stop or an underrun, so after a pause or a
# hiccup that period was never sent again and the app's sound stalled for
# good (fixed upstream by virtsnd_pcm_msg_reset). Run in WSL Debian, which
# has the kernel headers; writes build/virtio_snd.ko.xz for tools/add-sound.sh.
#
#   bash tools/build-virtio-snd.sh
set -euo pipefail
KVER=6.12.107+deb13-amd64
TAG=v6.12.107
WIN=$(cd "$(dirname "$0")/.." && pwd)
WORK=$HOME/aeros-virtio-snd
rm -rf "$WORK" && mkdir -p "$WORK"
cd "$WORK"
for file in virtio_card.c virtio_card.h virtio_chmap.c virtio_ctl_msg.c virtio_ctl_msg.h \
    virtio_jack.c virtio_kctl.c virtio_pcm.c virtio_pcm.h virtio_pcm_msg.c virtio_pcm_ops.c; do
  curl -fsS -o "$file" "https://raw.githubusercontent.com/gregkh/linux/$TAG/sound/virtio/$file"
done
cat > Makefile <<'EOF'
obj-m += virtio_snd.o
virtio_snd-y := virtio_card.o virtio_chmap.o virtio_ctl_msg.o virtio_jack.o \
	virtio_kctl.o virtio_pcm.o virtio_pcm_msg.o virtio_pcm_ops.o
EOF
# The fix: forget half-filled periods when the stream is prepared again.
grep -q '^void virtsnd_pcm_msg_free(struct virtio_pcm_substream \*vss);' virtio_pcm.h
sed -i 's/^void virtsnd_pcm_msg_free(struct virtio_pcm_substream \*vss);/&\nvoid virtsnd_pcm_msg_reset(struct virtio_pcm_substream *vss);/' virtio_pcm.h
cat >> virtio_pcm_msg.c <<'EOF'

/* Backport (AerOS): forget partly filled periods on prepare. */
void virtsnd_pcm_msg_reset(struct virtio_pcm_substream *vss)
{
	unsigned int i;

	for (i = 0; vss->msgs && i < vss->nmsgs; ++i)
		vss->msgs[i]->length = 0;
}
EOF
test "$(grep -c '^	vss->msg_count = 0;$' virtio_pcm_ops.c)" = 1
sed -i 's/^	vss->msg_count = 0;$/&\n	virtsnd_pcm_msg_reset(vss);/' virtio_pcm_ops.c
grep -n -A1 'vss->msg_count = 0;' virtio_pcm_ops.c
make -s -C /lib/modules/$KVER/build M="$WORK" modules
strip --strip-debug virtio_snd.ko
modinfo virtio_snd.ko | grep -E '^(vermagic|name):'
xz -f --check=crc32 virtio_snd.ko
mkdir -p "$WIN/build"
cp virtio_snd.ko.xz "$WIN/build/virtio_snd.ko.xz"
ls -la "$WIN/build/virtio_snd.ko.xz"
