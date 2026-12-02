#!/bin/sh
# Links vkprobe.c with Mesa's RADV (built for musl by Zig, see
# musl-cross.ini and docs/MESA_PLAN.md) into one static-PIE program, the
# kind AerOS runs natively.
set -e
BUILD=${BUILD:-$HOME/aeros-mesa/build-musl}
MESA=${MESA:-$HOME/aeros-mesa/mesa}
ZIG=${ZIG:-$HOME/aeros-mesa/zig-x86_64-linux-0.17.0/zig}
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${OUT:-$HOME/aeros-mesa/vkprobe-musl}
cd "$BUILD"
"$ZIG" cc -target x86_64-linux-musl -O2 -fPIE -I"$MESA/include" -c "$HERE/vkprobe.c" -o vkprobe.o
ninja -t commands src/amd/vulkan/libvulkan_radeon.so | tail -1 |
	sed -e 's| -o src/amd/vulkan/libvulkan_radeon.so| -o '"$OUT"' vkprobe.o|' \
	    -e 's| -shared| -static -pie|' -e 's| -Wl,-soname,[^ ]*||' -e 's| -Wl,--no-undefined||' \
	    -e 's| -Wl,--version-script[, ][^ ]*||' -e 's| -Wl,-Bsymbolic||' -e 's| -Wl,-O1||' \
	    -e 's| -Wl,--as-needed||' > link-vkprobe.sh
sh link-vkprobe.sh
"$OUT" || echo "vkprobe exit $?"
