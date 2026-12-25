#!/bin/bash
# Gives the Linux guest's apps a modern look: the Inter font, the Orchis theme
# (GTK 3; GTK 4 apps bring their own) and the Papirus icons apps use in their
# menus and toolbars. The files come from Debian's packages, whose signatures
# apt checks. Safe to run again. Run as root in WSL Debian:
#
#   bash tools/guest-looks.sh ROOT-DIRECTORY
set -euo pipefail
ROOT=${1:?root directory}
KEEP=${LOOKS_CACHE:-/root/aeros-looks}
mkdir -p "$KEEP"
chmod 755 "$KEEP"
cd "$KEEP"
for package in fonts-inter-variable orchis-gtk-theme papirus-icon-theme; do
  ls "$package"_*.deb >/dev/null 2>&1 || apt-get -o APT::Sandbox::User=root download "$package"
  [ -d "$package" ] || dpkg-deb -x "$package"_*.deb "$package"
  install -D -m 644 "$package/usr/share/doc/$package/copyright" "$ROOT/usr/share/doc/$package/copyright"
done

mkdir -p "$ROOT/usr/share/fonts/truetype" "$ROOT/usr/share/themes" "$ROOT/usr/share/icons/Papirus"
cp -a fonts-inter-variable/usr/share/fonts/truetype/inter-vf "$ROOT/usr/share/fonts/truetype/"
rm -rf "$ROOT/usr/share/themes/Orchis-Light"
mkdir -p "$ROOT/usr/share/themes/Orchis-Light"
cp -a orchis-gtk-theme/usr/share/themes/Orchis-Light/{index.theme,gtk-3.0} "$ROOT/usr/share/themes/Orchis-Light/"
# Only what menus and toolbars use: all of it is 218 MB, mostly app icons.
P=papirus-icon-theme/usr/share/icons/Papirus
rm -rf "$ROOT/usr/share/icons/Papirus"
mkdir -p "$ROOT/usr/share/icons/Papirus"
# What was left out comes from Adwaita. GTK loops until it crashes when a
# theme and those behind it have no picture for "image-missing".
sed 's/^Inherits=.*/Inherits=Adwaita,hicolor/' "$P/index.theme" > "$ROOT/usr/share/icons/Papirus/index.theme"
grep -q '^Inherits=Adwaita,hicolor' "$ROOT/usr/share/icons/Papirus/index.theme"
for part in 16x16/{actions,devices,places,mimetypes,panel} 22x22/{actions,places} 24x24/{actions,places} \
  48x48/{places,mimetypes,status} symbolic; do
  [ -d "$P/$part" ] || continue
  mkdir -p "$(dirname "$ROOT/usr/share/icons/Papirus/$part")"
  cp -a "$P/$part" "$ROOT/usr/share/icons/Papirus/$part"
done
find "$ROOT/usr/share/icons/Adwaita" -name 'image-missing*' | grep -q . || { echo "Adwaita has no image-missing"; exit 1; }
# Links to icons that were left out.
find "$ROOT/usr/share/icons/Papirus" -xtype l -delete
find "$ROOT/usr/share/themes/Orchis-Light" -xtype l

mkdir -p "$ROOT/etc/gtk-3.0" "$ROOT/etc/gtk-4.0" "$ROOT/etc/fonts"
printf '[Settings]\ngtk-theme-name=Orchis-Light\ngtk-icon-theme-name=Papirus\ngtk-font-name=Inter Variable 10\ngtk-xft-antialias=1\ngtk-xft-hinting=1\ngtk-xft-hintstyle=hintslight\ngtk-xft-rgba=none\n' \
  > "$ROOT/etc/gtk-3.0/settings.ini"
# GTK 4 apps are drawn for Adwaita's icons.
printf '[Settings]\ngtk-icon-theme-name=Adwaita\ngtk-font-name=Inter Variable 10\n' > "$ROOT/etc/gtk-4.0/settings.ini"
cat > "$ROOT/etc/fonts/local.conf" <<'FONTS'
<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig>
  <!-- Apps that ask for no font in particular get Inter instead of DejaVu. -->
  <alias binding="strong"><family>sans-serif</family><prefer><family>Inter Variable</family></prefer></alias>
  <alias binding="strong"><family>system-ui</family><prefer><family>Inter Variable</family></prefer></alias>
  <alias binding="strong"><family>Inter</family><prefer><family>Inter Variable</family></prefer></alias>
</fontconfig>
FONTS
# GNOME's own settings win over the files above, and ask for a font that isn't
# here. Apps on a screen with small pixels get the copy with larger text
# (tools/aeros-run.py).
SCHEMAS=$ROOT/usr/share/glib-2.0/schemas
LARGE=$ROOT/usr/share/aeros/large-text
COMPILE=/usr/lib/x86_64-linux-gnu/glib-2.0/glib-compile-schemas
if [ -f "$SCHEMAS/org.gnome.desktop.interface.gschema.xml" ]; then
  cat > "$SCHEMAS/90_aeros.gschema.override" <<'SETTINGS'
[org.gnome.desktop.interface]
font-name='Inter Variable 10'
document-font-name='Inter Variable 10'
monospace-font-name='DejaVu Sans Mono 10'
color-scheme='prefer-dark'
SETTINGS
  rm -rf "$LARGE"
  mkdir -p "$LARGE"
  cp "$SCHEMAS/org.gnome.desktop.interface.gschema.xml" "$SCHEMAS/org.gnome.desktop.enums.xml" \
    "$SCHEMAS/90_aeros.gschema.override" "$LARGE/"
  echo 'text-scaling-factor=1.5' >> "$LARGE/90_aeros.gschema.override"
  chroot "$ROOT" "$COMPILE" --strict /usr/share/glib-2.0/schemas
  chroot "$ROOT" "$COMPILE" --strict /usr/share/aeros/large-text
fi
chroot "$ROOT" fc-cache -f
chroot "$ROOT" gtk-update-icon-cache -q -f /usr/share/icons/Papirus || true
echo "font: $(chroot "$ROOT" fc-match sans-serif)"
du -sm "$ROOT/usr/share/icons/Papirus" "$ROOT/usr/share/themes/Orchis-Light"
