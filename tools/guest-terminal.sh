#!/bin/bash
# Gives the Linux guest a terminal in which commands from the web work: the
# tools they call (curl, wget, sudo, nano ...), pip and pipx, apt set up for this small
# system, and stand-ins for the installers of other kinds of Linux. Needs a
# network: the packages come from Debian, whose signatures apt checks. Safe to
# run again. Run as root in WSL Debian:
#
#   bash tools/guest-terminal.sh ROOT-DIRECTORY
set -euo pipefail
ROOT=${1:?root directory}
WIN=$(cd "$(dirname "$0")/.." && pwd)
NEED=()
for package in curl wget sudo nano less bash-completion unzip zip xz-utils file \
  iputils-ping iproute2 bind9-dnsutils traceroute htop vim-tiny git \
  python3-pip pipx; do
  chroot "$ROOT" dpkg -s $package >/dev/null 2>&1 || NEED+=($package)
done
mkdir -p "$ROOT/etc/apt/apt.conf.d"
cat > "$ROOT/etc/apt/apt.conf.d/90aeros" <<'CONF'
// No _apt user in this small system; signatures are checked with gpgv. The
// clock can be days off the mirror's. Recommended extras would fill the disk.
APT::Sandbox::User "root";
APT::Key::GPGVCommand "/usr/bin/gpgv";
APT::Install-Recommends "false";
Acquire::Check-Date "false";
Acquire::Check-Valid-Until "false";
Acquire::Languages "none";
CONF
if [ ${#NEED[@]} -gt 0 ]; then
  mount --bind /dev "$ROOT/dev"
  mount -t proc proc "$ROOT/proc"
  mount -t tmpfs tmpfs "$ROOT/run"
  trap 'umount "$ROOT/run" "$ROOT/proc" "$ROOT/dev" 2>/dev/null || true' EXIT
  cp /etc/resolv.conf "$ROOT/run/resolv.conf"
  chroot "$ROOT" apt-get update -qq
  DEBIAN_FRONTEND=noninteractive chroot "$ROOT" apt-get install -y -qq "${NEED[@]}"
  chroot "$ROOT" apt-get clean
  rm -rf "$ROOT"/var/lib/apt/lists/* "$ROOT"/var/log/apt "$ROOT"/var/log/dpkg.log
  umount "$ROOT/run" "$ROOT/proc" "$ROOT/dev"
  trap - EXIT
fi
mkdir -p "$ROOT/usr/share/aeros"
# sudo and others look up the computer's own name.
echo aeros > "$ROOT/etc/hostname"
grep -q '[[:space:]]aeros$' "$ROOT/etc/hosts" 2>/dev/null ||
  printf '127.0.0.1\tlocalhost\n127.0.1.1\taeros\n' >> "$ROOT/etc/hosts"
cp "$WIN/tools/guest/bashrc" "$ROOT/usr/share/aeros/"
# Every shell, not only the terminal's own, says how to get a missing command.
grep -q aeros-not-found "$ROOT/etc/bash.bashrc" || cat >> "$ROOT/etc/bash.bashrc" <<'BASHRC'
# aeros-not-found
command_not_found_handle() {
  echo "$1: not installed. Try: apt install $1"
  return 127
}
BASHRC
# Commands pipx and "pip install --user" put in ~/.local/bin are found.
grep -q aeros-local-bin "$ROOT/etc/bash.bashrc" ||
  printf '# aeros-local-bin\ncase ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) PATH="$HOME/.local/bin:$PATH" ;; esac\n' >> "$ROOT/etc/bash.bashrc"
# "pip install NAME" works as people copy it (Debian refuses it otherwise);
# the apps' own Python stays standard-library only.
mkdir -p "$ROOT/etc"
printf '[global]\nbreak-system-packages = true\nroot-user-action = ignore\n' > "$ROOT/etc/pip.conf"
# Selecting copies; Ctrl+V, Ctrl+Shift+V, Shift+Insert or a right click paste.
cp "$WIN/tools/guest/Xresources" "$ROOT/etc/aeros/Xresources"
install -D -m 755 "$WIN/tools/aeros-terminal.sh" "$ROOT/usr/local/bin/aeros-terminal"
# Apps start dark, like AerOS (theme settings in these two).
install -D -m 755 "$WIN/tools/aeros-run.py" "$ROOT/usr/local/bin/aeros-run"
install -D -m 755 "$WIN/tools/aeros-install.py" "$ROOT/usr/local/bin/aeros-install"
install -D -m 755 "$WIN/tools/aeros-firefox.sh" "$ROOT/usr/local/bin/aeros-firefox"
# App entries packages keep elsewhere (Spotify) get into the list of apps:
# after every apt run, and when the Linux session starts.
install -D -m 755 "$WIN/tools/aeros-app-entries.py" "$ROOT/usr/local/bin/aeros-app-entries"
cat > "$ROOT/etc/apt/apt.conf.d/80aeros-app-entries" <<'CONF'
DPkg::Post-Invoke { "if [ -x /usr/local/bin/aeros-app-entries ]; then /usr/local/bin/aeros-app-entries || true; fi"; };
CONF
grep -q aeros-app-entries "$ROOT/etc/aeros/xinitrc" ||
  sed -i 's|^aeros-agent &$|aeros-app-entries 2>/dev/null\naeros-agent \&|' "$ROOT/etc/aeros/xinitrc"
# An app that plays only through PulseAudio gets it once the network is up.
grep -q 'aeros-install audio' "$ROOT/etc/aeros/xinitrc" ||
  sed -i 's|^aeros-agent &$|aeros-agent \&\n(for try in 1 2 3 4 5 6; do sleep 30; aeros-install audio >/dev/null 2>/dev/console \&\& break; done) \&|' "$ROOT/etc/aeros/xinitrc"
# The terminal is root, and apps built on Chrome won't run as root: typed
# there, they open as the user, like from the dock.
grep -q aeros-gui-apps "$ROOT/etc/bash.bashrc" || cat >> "$ROOT/etc/bash.bashrc" <<'BASHRC'
# aeros-gui-apps
if [ "$(id -u)" = 0 ] && command -v aeros-app-entries >/dev/null; then
  for __aeros_app in $(aeros-app-entries chrome-apps 2>/dev/null); do
    eval "$__aeros_app() { aeros-app-entries open $__aeros_app || command $__aeros_app \"\$@\"; }"
  done
  unset __aeros_app
fi
BASHRC
for name in apt apt-get; do install -D -m 755 "$WIN/tools/aeros-apt.sh" "$ROOT/usr/local/bin/$name"; done
for name in snap pacman yay dnf yum flatpak zypper brew; do
  install -D -m 755 "$WIN/tools/aeros-other-manager.py" "$ROOT/usr/local/bin/$name"
done
cat > "$ROOT/usr/share/applications/aeros-terminal.desktop" <<'ENTRY'
[Desktop Entry]
Type=Application
Name=AerDeb Terminal
Exec=aeros-terminal
Categories=System;
ENTRY
