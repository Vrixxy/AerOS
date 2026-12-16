#!/bin/sh
# Installs apps for the AerOS store: Debian packages, or Flathub apps
# ("flathub:<id>") through flatpak, which is set up on first use.
# The agent reads the last line of the log: DONE / FAILED / anything = running.
# The outcome and the end of the log also go to the console (GUEST.LOG).
LOG=/tmp/aeros-install.log
echo "starting $*" > $LOG
export DEBIAN_FRONTEND=noninteractive
# Run apt as root (no _apt sandbox user in this tiny system) and verify
# signatures with gpgv. The guest clock can be a few days off the mirror's:
# skip the date checks.
APT="-o APT::Sandbox::User=root -o APT::Key::GPGVCommand=/usr/bin/gpgv -o Acquire::Check-Date=false -o Acquire::Check-Valid-Until=false"
MARK=/var/lib/apt/aeros-updated

finish() {
  echo "$1" >> $LOG
  { echo "AEROS_LINUX_INSTALL $1 $ARGS"; tail -n 12 $LOG | sed 's/^/  /'; } > /dev/console 2>/dev/null
  exit 0
}

# Package lists that failed to download must not count as done: apt-get
# update only warns then, and the store would fail for good afterwards.
known() {
  apt-cache $APT show "$1" >/dev/null 2>&1
}

lists_for() {
  if [ -f $MARK ] && known "$1"; then
    return 0
  fi
  rm -f $MARK
  for try in 1 2 3; do
    echo "updating package lists" >> $LOG
    if apt-get $APT update --error-on=any -o Acquire::Languages=none >> $LOG 2>&1 && known "$1"; then
      : > $MARK
      return 0
    fi
    sleep 5
  done
  echo "could not download the list of apps (is Linux online?)" >> $LOG
  return 1
}

ARGS="$*"
case "$1" in
flathub:*)
  ID=${1#flathub:}
  if ! command -v flatpak >/dev/null 2>&1; then
    lists_for flatpak || finish FAILED
    echo "setting up flatpak" >> $LOG
    apt-get $APT install -y --no-install-recommends flatpak >> $LOG 2>&1 || finish FAILED
  fi
  echo "adding Flathub" >> $LOG
  flatpak remote-add --system --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo >> $LOG 2>&1 || finish FAILED
  echo "installing $ID" >> $LOG
  if flatpak install --system -y --noninteractive flathub "$ID" >> $LOG 2>&1; then finish DONE; else finish FAILED; fi
  ;;
*)
  lists_for "$1" || finish FAILED
  echo "installing $*" >> $LOG
  if apt-get $APT install -y --no-install-recommends "$@" >> $LOG 2>&1; then finish DONE; else finish FAILED; fi
  ;;
esac
