#!/bin/sh
# gpu-test: does the laptop's graphics chip work for Linux apps? Shows a
# turning cube drawn by it. Each step also goes to AerOS's GUEST.LOG. When all
# of it works, apps use the chip from then on ("gpu-test off" ends that).
say() { echo "$*"; echo "AEROS_LINUX_GPU $*" > /dev/console; }
[ "$(id -u)" = 0 ] || exec sudo "$0" "$@"
# Gone until the test has passed, so after a freeze apps draw without the chip.
WORKS=/run/data/gpu-works
rm -f "$WORKS"; sync
[ "$1" = off ] && { echo "Apps draw without the graphics chip again. Reopen the ones that are open."; exit 0; }
export DISPLAY="${DISPLAY:-:0}" XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run}"
# Without a shared-buffer way to the screen yet, finished frames are copied.
export MESA_VK_WSI_DEBUG=sw VK_DRIVER_FILES=/usr/share/vulkan/icd.d/radeon_icd.json
if [ ! -e /dev/dri/renderD128 ]; then
  echo 1 > /sys/bus/pci/rescan
  modprobe aeros_drm || { say "step=driver ok=false"; exit 1; }
  sleep 1
fi
[ -e /dev/dri/renderD128 ] || { say "step=chip ok=false (AerOS offers no graphics chip)"; exit 1; }
say "step=chip ok=true"
timeout 40 gpu-check > /tmp/gpu-check.log 2>&1
say "check ended code=$?"
grep -E "ok=false|driver=|chip=|failures=|^speed" /tmp/gpu-check.log | while read -r line; do say "check $line"; done
say "last $(tail -1 /tmp/gpu-check.log)"
RADV_DEBUG=startup timeout 30 vulkaninfo --summary > /tmp/gpu-test.log 2>&1
code=$?
grep -E 'deviceName|driverInfo|apiVersion|rror|failed|radv|amdgpu' /tmp/gpu-test.log | head -12 | while read -r line; do say "info $line"; done
say "step=ask code=$code"
[ $code = 0 ] && grep -qi 'radeon\|radv' /tmp/gpu-test.log || { dmesg | tail -5 > /dev/console; exit 1; }
echo "A window with a turning cube should open for a few seconds."
start=$(date +%s%N)
timeout 60 vkcube --c 600 --present_mode 0 --suppress_popups > /tmp/gpu-cube.log 2>&1
code=$?
took=$(( ($(date +%s%N) - start) / 1000000 ))
tail -4 /tmp/gpu-cube.log | while read -r line; do say "cube $line"; done
say "step=draw code=$code frames=600 ms=$took"
[ $code = 0 ] || exit 1
echo "The cube works: $((600000 / (took > 0 ? took : 1))) pictures per second."
# The same through OpenGL, which most apps use (see aeros-run).
echo "Now three turning gears, for a few seconds."
env -u LIBGL_ALWAYS_SOFTWARE MESA_LOADER_DRIVER_OVERRIDE=zink LIBGL_KOPPER_DRI2=1 vblank_mode=0 \
  timeout 12 glxgears -info > /tmp/gpu-gears.log 2>&1
grep -E "GL_RENDERER|frames in|rror|failed" /tmp/gpu-gears.log | head -5 | while read -r line; do say "gears $line"; done
if grep -q "GL_RENDERER.*zink.*Radeon" /tmp/gpu-gears.log && grep -q "frames in" /tmp/gpu-gears.log; then
  # Video too, when programs can share buffers and the chip takes H.264.
  VIDEO=
  MESA_LOADER_DRIVER_OVERRIDE=zink timeout 20 vainfo --display drm --device /dev/dri/renderD128 > /tmp/gpu-video.log 2>&1
  grep -E "Driver version|rror|failed" /tmp/gpu-video.log | head -4 | while read -r line; do say "video $line"; done
  grep -q "share-same ok=true" /tmp/gpu-check.log && grep -q "VAProfileH264High.*VLD" /tmp/gpu-video.log && VIDEO=video
  say "step=video ok=$([ -n "$VIDEO" ] && echo true || echo false) kinds=$(grep -c VLD /tmp/gpu-video.log)"
  echo "$VIDEO" > "$WORKS" && sync && say "step=apps ok=true"
  # Where the time of large pictures goes (only noted).
  timeout 20 picture-speed 2>&1 | while read -r line; do say "picture $line"; done
  start=$(date +%s%N)
  timeout 20 vkcube --c 60 --width 2400 --height 1400 --present_mode 0 --suppress_popups > /dev/null 2>&1
  say "large cube frames=60 ms=$(( ($(date +%s%N) - start) / 1000000 ))"
  used() { awk '{printf "%d/%d", $14 * 10, $15 * 10}' "/proc/$1/stat" 2>/dev/null; }
  SCREEN=$(pidof Xorg | cut -d" " -f1) AGENT=$(pidof aeros-agent | cut -d" " -f1)
  say "large before: screen $(used "$SCREEN") agent $(used "$AGENT") ms own/system"
  env -u LIBGL_ALWAYS_SOFTWARE MESA_LOADER_DRIVER_OVERRIDE=zink LIBGL_KOPPER_DRI2=1 vblank_mode=0 \
    glxgears -geometry 2400x1400 > /tmp/gpu-large.log 2>&1 &
  GEARS=$!
  sleep 8
  say "large after: screen $(used "$SCREEN") agent $(used "$AGENT") gears $(used "$GEARS") ms own/system"
  kill "$GEARS"
  grep "frames in" /tmp/gpu-large.log | head -1 | while read -r line; do say "large $line"; done
  echo "It all works. Linux apps now use the graphics chip: reopen the ones that are open."
else
  say "step=apps ok=false"
  exit 1
fi
