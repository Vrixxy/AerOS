#!/bin/sh
# In front of Debian's apt and apt-get, so the first "apt install" works: it
# gets the list of apps when there is none or an old one, and afterwards what
# every app with a window needs here. Installed as /usr/local/bin/apt and
# /usr/local/bin/apt-get.
REAL=/usr/bin/${0##*/}
# Packages' questions take their usual answer; asking needs parts left out here.
export DEBIAN_FRONTEND=${DEBIAN_FRONTEND:-noninteractive}
for word in "$@"; do
  case $word in
  install | reinstall | upgrade | full-upgrade | dist-upgrade | search | show | policy)
    aeros-install lists || exit 1
    "$REAL" "$@"
    code=$?
    case $word in install | reinstall) [ $code = 0 ] && aeros-install parts ;; esac
    exit $code
    ;;
  -*) ;;
  *) break ;;
  esac
done
exec "$REAL" "$@"
