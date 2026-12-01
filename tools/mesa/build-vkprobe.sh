#!/bin/sh
# Links vkprobe.c with Mesa's RADV into one static-PIE program (WSL Debian).
# Reuses the link line ninja uses for libvulkan_radeon.so, swapping -shared
# for -static-pie and the subprojects' shared libraries for archives made
# from their objects.
set -e
BUILD=${BUILD:-$HOME/aeros-mesa/build}
MESA=${MESA:-$HOME/aeros-mesa/mesa}
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${OUT:-$HOME/aeros-mesa/vkprobe}
cd "$BUILD"
for lib in subprojects/libdrm-2.4.133/libdrm.so.2.133.0 \
	   subprojects/libdrm-2.4.133/amdgpu/libdrm_amdgpu.so.1.133.0 \
	   subprojects/zlib-1.3.1/libz.so.1.3.1 \
	   subprojects/expat-2.5.0/libexpat.so.1.8.10; do
	rm -f "$lib.a"
	ar rcs "$lib.a" "$lib.p"/*.o
done
cc -O2 -fPIE -I"$MESA/include" -c "$HERE/vkprobe.c" -o vkprobe.o
ninja -t commands src/amd/vulkan/libvulkan_radeon.so | tail -1 |
	sed -e 's| -o src/amd/vulkan/libvulkan_radeon.so| -o '"$OUT"' vkprobe.o|' \
	    -e 's| -shared| -static-pie|' -e 's| -Wl,-soname,[^ ]*||' -e 's| -Wl,--no-undefined||' \
	    -e 's|\(subprojects/[^ ]*\.so\.[0-9.]*\)|\1.a|g' > link.sh
sh link.sh
file "$OUT"
"$OUT" || true
