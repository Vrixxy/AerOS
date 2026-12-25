#!/bin/sh
# Firefox for AerOS's Linux: the graphics chip only once gpu-test has passed
# (see aeros-run), no sandbox (user namespaces are not
# available), a throwaway profile in RAM. Installed as
# /usr/local/bin/aeros-firefox.
export GTK_THEME=Adwaita:dark GDK_BACKEND=x11 NO_AT_BRIDGE=1 MOZ_DBUS_REMOTE=0 MOZ_DISABLE_CONTENT_SANDBOX=1 MOZ_DISABLE_GMP_SANDBOX=1 MOZ_DISABLE_RDD_SANDBOX=1 MOZ_DISABLE_SOCKET_PROCESS_SANDBOX=1 MOZ_DISABLE_GPU_SANDBOX=1
# An installed app that opens a link is another user, with a home of its own.
H=/tmp/home
[ "$(id -u)" = 0 ] || H=$HOME/.firefox
P=$H/ffprofile
LOCK=$H/firefox.lock
mkdir -p $H
# One Firefox: two on the same profile break each other. It holds the lock
# for as long as it runs; a press meanwhile opens a window in it, and one
# while it is still opening does nothing.
exec 9>>$LOCK
if ! flock -n 9; then
  [ $(($(date +%s) - $(stat -c %Y $LOCK))) -lt 10 ] && exit 0
  exec 9>&-
  exec firefox-esr --profile $P --new-window "${1:-about:blank}"
fi
touch $LOCK
aeros-ffprofile $P
# On a screen with many small pixels everything is half again as large, and
# the first window takes about two thirds of it, clear of AerOS's dock.
IFS=, read -r WIDE TALL < /sys/class/graphics/fb0/virtual_size
SCALE=1.0 TENTHS=10
[ "${WIDE:-0}" -ge 2400 ] && SCALE=1.5 TENTHS=15
[ -f $P/xulstore.json ] || printf '{"chrome://browser/content/browser.xhtml":{"main-window":{"sizemode":"normal","screenX":"0","screenY":"0","width":"%d","height":"%d"}}}' \
  $((${WIDE:-2048} * 62 / 10 / TENTHS)) $((${TALL:-1152} * 61 / 10 / TENTHS)) > $P/xulstore.json
# As many pictures a second as the screen shows (AerOS writes that down):
# 60 on a screen with 90 come unevenly.
HZ=$(cat /run/aeros-hz 2>/dev/null)
[ "${HZ:-0}" -ge 30 ] && [ "$HZ" -le 144 ] || HZ=60
cat > $P/user.js <<'PREFS'
user_pref("layers.acceleration.disabled", true);
user_pref("gfx.webrender.software", true);
user_pref("security.sandbox.content.level", 0);
user_pref("dom.ipc.processCount", 1);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.startup.homepage", "about:blank");
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("app.update.enabled", false);
user_pref("media.hardware-video-decoding.enabled", false);
// The guest network is IPv4-only (QEMU user-mode NAT): don't try AAAA
// addresses first, and skip DNS-over-HTTPS so the guest's resolver is used.
user_pref("network.dns.disableIPv6", true);
user_pref("network.trr.mode", 5);
user_pref("network.proxy.type", 0);
// Skip the first-run onboarding pages.
user_pref("browser.aboutwelcome.enabled", false);
user_pref("trailhead.firstrun.didSeeAboutWelcome", true);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("startup.homepage_welcome_url", "");
user_pref("startup.homepage_welcome_url.additional", "");
user_pref("browser.newtabpage.enabled", false);
// Drawn by the processor: no decorative animations, but smooth scrolling.
// No background network chatter.
user_pref("general.smoothScroll", true);
user_pref("toolkit.cosmeticAnimations.enabled", false);
user_pref("browser.sessionstore.interval", 600000);
user_pref("browser.cache.disk.enable", false);
user_pref("browser.cache.memory.capacity", 65536);
user_pref("browser.safebrowsing.malware.enabled", false);
user_pref("browser.safebrowsing.phishing.enabled", false);
user_pref("network.captive-portal-service.enabled", false);
user_pref("network.connectivity-service.enabled", false);
user_pref("extensions.pocket.enabled", false);
user_pref("browser.discovery.enabled", false);
user_pref("toolkit.telemetry.enabled", false);
user_pref("browser.tabs.animate", false);
user_pref("image.mem.decode_bytes_at_a_time", 65536);
user_pref("dom.ipc.keepProcessesAlive.web", 1);
user_pref("gfx.canvas.accelerated", false);
PREFS
printf 'user_pref("layout.css.devPixelsPerPx", "%s");\nuser_pref("layout.frame_rate", %d);\n' $SCALE $HZ >> $P/user.js
# A crash with the chip: from then on without it, until the next gpu-test.
FAILED=/run/data/gpu-no-firefox
[ "$(id -u)" = 0 ] || FAILED=$H/gpu-no-firefox
if [ -e /run/data/gpu-works ] && ! [ "$FAILED" -nt /run/data/gpu-works ]; then
  [ -e /dev/dri/renderD128 ] || { [ "$(id -u)" = 0 ] && echo 1 > /sys/bus/pci/rescan && modprobe aeros_drm; }
  if [ -e /dev/dri/renderD128 ]; then
    unset LIBGL_ALWAYS_SOFTWARE
    export MESA_LOADER_DRIVER_OVERRIDE=zink LIBGL_KOPPER_DRI2=1 MESA_VK_WSI_DEBUG=sw
    cat >> $P/user.js <<'PREFS'
user_pref("layers.acceleration.disabled", false);
user_pref("gfx.webrender.software", false);
user_pref("gfx.webrender.all", true);
user_pref("gfx.canvas.accelerated", true);
user_pref("webgl.force-enabled", true);
PREFS
    grep -q video /run/data/gpu-works && cat >> $P/user.js <<'PREFS'
user_pref("media.hardware-video-decoding.enabled", true);
user_pref("media.ffmpeg.vaapi.enabled", true);
PREFS
    firefox-esr --profile $P "$@"
    CODE=$?
    case $CODE in 132|134|135|136|139) ;; *) exit $CODE ;; esac
    echo "AEROS_FIREFOX crashed=$CODE chip=off"
    : > "$FAILED"
    unset MESA_LOADER_DRIVER_OVERRIDE LIBGL_KOPPER_DRI2 MESA_VK_WSI_DEBUG
    exec "$0" "$@"
  fi
fi
exec firefox-esr --profile $P "$@"
