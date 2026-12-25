#!/bin/sh
# The Linux terminal: a shell in which commands copied from the web work
# (apt, sudo, curl ...), with the clipboard on the usual keys. Installed as
# /usr/local/bin/aeros-terminal.
#
#   aeros-terminal                        a shell
#   aeros-terminal --run TITLE PROGRAM..  an app that lives in a terminal
#                                         (htop, vim), as whoever asks
window() {
  TITLE=$1; shift
  IFS=, read -r WIDE TALL < /sys/class/graphics/fb0/virtual_size
  SIZE=11
  [ "${WIDE:-0}" -ge 2400 ] && SIZE=16
  # Colours that can be read on the dark background (xterm's blue can't).
  exec xterm -title "$TITLE" -geometry 96x28 -sl 5000 -b 12 \
    -fa 'DejaVu Sans Mono' -fs $SIZE -bg '#101418' -fg '#dde3ea' -cr '#7fb4ff' \
    -xrm '*color0: #1b2128' -xrm '*color1: #ff6b6b' -xrm '*color2: #5fd38a' \
    -xrm '*color3: #e6c15a' -xrm '*color4: #6aa6ff' -xrm '*color5: #c98cf0' \
    -xrm '*color6: #58c7d6' -xrm '*color7: #c8d0d9' -xrm '*color8: #66717d' \
    -xrm '*color9: #ff8f8f' -xrm '*color10: #86e3a7' -xrm '*color11: #f2d680' \
    -xrm '*color12: #93bfff' -xrm '*color13: #dbb0f7' -xrm '*color14: #86dbe6' \
    -xrm '*color15: #ffffff' +sb -bc -selbg '#2f4a6b' -e "$@"
}
if [ "$1" = --run ]; then
  shift
  window "$@"
fi
H=/run/data/root
mkdir -p $H 2>/dev/null || { H=/tmp/root; mkdir -p $H; }
for name in Documents Downloads Pictures Music Videos Desktop; do
  [ -d /run/aeros-home/$name ] && [ ! -e $H/$name ] && ln -s /run/aeros-home/$name $H/$name
done
[ -e $H/.bashrc ] || cp /usr/share/aeros/bashrc $H/.bashrc
export HOME=$H SHELL=/bin/bash LANG=C.UTF-8 LC_ALL=C.UTF-8
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/usr/games
cd $H
window "AerDeb Terminal" /bin/bash "$@"
