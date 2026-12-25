#!/bin/bash
# guest-gpu.sh ROOT: the graphics chip for Linux apps: AerOS's driver
# (tools/build-aeros-drm.sh), AMD's Vulkan driver and gpu-test.
set -e
ROOT=$1
WIN=$(cd "$(dirname "$0")/.." && pwd)
KVER=${KVER:-6.12.107+deb13-amd64}
[ -f "$WIN/build/aeros_drm.ko.xz" ] || bash "$WIN/tools/build-aeros-drm.sh"
install -D -m 644 "$WIN/build/aeros_drm.ko.xz" "$ROOT/usr/lib/modules/$KVER/updates/aeros_drm.ko.xz"
depmod -b "$ROOT/usr" "$KVER" 2>/dev/null || depmod -b "$ROOT" "$KVER"
PACKAGES=$(mktemp -d)
trap 'rm -rf "$PACKAGES"' EXIT
(cd "$PACKAGES" && apt-get -o APT::Sandbox::User=root -qq download mesa-vulkan-drivers vulkan-tools mesa-utils-bin vainfo
 for package in *.deb; do dpkg-deb -x "$package" files; done)
# Of the package, only this laptop's kind of chip (the image is small).
install -D -m 644 "$PACKAGES/files/usr/lib/x86_64-linux-gnu/libvulkan_radeon.so" "$ROOT/usr/lib/x86_64-linux-gnu/libvulkan_radeon.so"
install -D -m 644 "$PACKAGES/files/usr/share/vulkan/icd.d/radeon_icd.json" "$ROOT/usr/share/vulkan/icd.d/radeon_icd.json"
install -m 755 "$PACKAGES/files/usr/bin/vkcube" "$PACKAGES/files/usr/bin/vulkaninfo" "$ROOT/usr/bin/"
install -m 755 "$(find "$PACKAGES/files/usr/bin" -name "glxgears*" -type f | head -1)" "$ROOT/usr/bin/glxgears"
gcc -O2 -Wall -o "$ROOT/usr/local/bin/gpu-check" "$WIN/tools/aeros-drm/gpu-check.c"
gcc -O2 -Wall -o "$ROOT/usr/local/bin/picture-speed" "$WIN/tools/aeros-drm/picture-speed.c" -lX11 -lXext
# Video decoding is in Mesa's library already.
LIB=usr/lib/x86_64-linux-gnu
gcc -O2 -Wall -shared -fPIC -fvisibility=hidden -DGALLIUM="\"/$LIB/$(basename "$ROOT/$LIB"/libgallium-*.so)\"" \
  -o "$ROOT/$LIB/dri/radeonsi_drv_video.so" "$WIN/tools/aeros-drm/aeros-va.c"
install -m 755 "$PACKAGES/files/usr/bin/vainfo" "$ROOT/usr/bin/vainfo"
tr -d '\r' < "$WIN/tools/gpu-test.sh" > "$ROOT/usr/local/bin/gpu-test"
chmod 755 "$ROOT/usr/local/bin/gpu-test"
