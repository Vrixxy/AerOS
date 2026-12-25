#!/bin/sh
# Puts Firefox's prepared profile (tools/make-firefox-profile.sh) in place
# unless there is one. Filling a new one kept Firefox from answering for a
# quarter of a minute after every start. Installed as
# /usr/local/bin/aeros-ffprofile.
P=${1:-/tmp/home/ffprofile}
[ -d "$P" ] && exit 0
mkdir -p "${P%/*}"
# The start of Linux and an early click on Firefox both ask for it: the
# second waits for the first one's copy.
exec 8>>"$P.lock"
flock 8
[ -d "$P" ] && exit 0
rm -rf "$P.new"
mkdir -p "$P.new"
[ -d /usr/share/aeros/ffprofile ] && cp -a /usr/share/aeros/ffprofile/. "$P.new/"
mv -T "$P.new" "$P" 2>/dev/null || rm -rf "$P.new"
mkdir -p "$P"
