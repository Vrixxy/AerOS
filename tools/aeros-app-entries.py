#!/usr/bin/python3
"""Keeps the list of apps complete: some packages leave their app entry
outside it (Spotify keeps spotify.desktop in /usr/share/spotify), so the dock
and the app grid never see them. Those entries get a link in
/usr/share/applications; links whose app was removed go. apt runs this after
every install or removal, and the Linux session at start.
Installed as /usr/local/bin/aeros-app-entries.

  aeros-app-entries               update the links
  aeros-app-entries chrome-apps   commands of apps that refuse to run as root
  aeros-app-entries open COMMAND  start that app as the user (from the terminal)
"""
import glob
import os
import re
import subprocess
import sys

APPS = '/usr/share/applications'
# Apps from Flathub; these entries are links themselves.
BOXED = '/var/lib/flatpak/exports/share/applications/'
PLACES = (BOXED + '*.desktop', '/usr/share/*/*.desktop', '/opt/*/*.desktop', '/opt/*/*/*.desktop')
SKIP = ('/usr/share/applications/', '/usr/share/doc/', '/usr/share/xsessions/',
        '/usr/share/wayland-sessions/', '/usr/share/autostart/', '/usr/share/templates/')
COMMAND = re.compile(r'[A-Za-z0-9][A-Za-z0-9._-]{0,40}')


def fields(path):
    found, inside = {}, False
    try:
        with open(path, errors='replace') as file:
            lines = file.read(1 << 16).split('\n')
    except OSError:
        return found
    for line in lines:
        if line.startswith('['):
            inside = line.strip() == '[Desktop Entry]'
        elif inside:
            key, _, value = line.partition('=')
            found.setdefault(key.strip(), value.strip())
    return found


def shown(entry):
    return (entry.get('Type') == 'Application' and entry.get('NoDisplay') != 'true'
            and entry.get('Hidden') != 'true' and entry.get('Exec') and entry.get('Name'))


def update():
    for link in glob.glob(APPS + '/*.desktop'):
        if os.path.islink(link) and not os.path.exists(link):
            os.remove(link)
    have = set(os.listdir(APPS))
    for path in sorted(path for place in PLACES for path in glob.glob(place)):
        name = os.path.basename(path)
        linked = os.path.islink(path) and not path.startswith(BOXED)
        if path.startswith(SKIP) or linked or name in have or not shown(fields(path)):
            continue
        os.symlink(path, APPS + '/' + name)
        have.add(name)


def program(entry):
    words = entry.get('Exec', '').split()
    return os.path.basename(words[0]) if words else ''


def built_on_chrome(command):
    """Chrome, or an app made with its engine (as aeros-run checks)."""
    for folder in os.environ.get('PATH', '/usr/bin').split(':'):
        path = os.path.join(folder, command)
        if os.access(path, os.X_OK):
            real = os.path.dirname(os.path.realpath(path))
            places = [real, os.path.dirname(real), '/usr/lib/' + command]
            return any(os.path.exists(place + '/icudtl.dat') for place in places)
    return False


def entries():
    for path in sorted(glob.glob(APPS + '/*.desktop')):
        entry = fields(path)
        if shown(entry):
            yield path, entry


def chrome_apps():
    names = {program(entry) for _, entry in entries()}
    print(' '.join(sorted(name for name in names if COMMAND.fullmatch(name) and built_on_chrome(name))))


def open_app(command):
    for path, entry in entries():
        if program(entry) == command:
            subprocess.Popen(['aeros-run', os.path.basename(path)], start_new_session=True,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            print('Opening %s in its own window.' % entry['Name'])
            return 0
    return 1


def main():
    if sys.argv[1:] == []:
        update()
    elif sys.argv[1:] == ['chrome-apps']:
        chrome_apps()
    elif len(sys.argv) == 3 and sys.argv[1] == 'open':
        sys.exit(open_app(sys.argv[2]))
    else:
        sys.exit(__doc__)


main()
