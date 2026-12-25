#!/usr/bin/python3
"""Notices apps that a Linux browser has downloaded, so AerOS can ask whether
to install them. Installed as /usr/local/sbin/aeros-downloads; init runs it.

An offer is /run/aeros-offer/NUMBER, a link to the file, and
/run/aeros-offer/current, which aeros-agent passes on to AerOS, a line each:
number, kind (1 an app to install, 2 something for another system, 3 a damaged
file), megabytes, name (or the other system), file name.
AerOS can ask about a file itself (it was opened in Files): aeros-agent
writes its place below the home folder to /run/aeros-offer/ask.
"""
import os
import re
import shutil
import subprocess
import tarfile
import time

PLACE = '/run/aeros-offer'
SHARED = '/run/aeros-home'
FOLDERS = (SHARED + '/Downloads', '/tmp/home/Downloads', '/run/data/home/Downloads')
USER = 1000
APPS = ('.deb', '.appimage', '.flatpakref')
FLATHUB = 'https://dl.flathub.org/repo/'
# What browsers call a file that isn't complete yet.
PARTS = ('.part', '.crdownload', '.download', '.tmp')
FOREIGN = {'.exe': 'Windows', '.msi': 'Windows', '.dmg': 'Mac', '.pkg': 'Mac', '.apk': 'Android',
           '.rpm': 'another kind of Linux', '.snap': 'another kind of Linux'}


def extension(name):
    return os.path.splitext(name)[1].lower()


def plain(text, most):
    return ''.join(c for c in text if ' ' <= c <= '~')[:most].strip()


def reader(*command):
    """Reads a stranger's file without root's rights."""
    return subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                            user=USER, group=USER, extra_groups=[])


def deb_name(path):
    """The app's name in its package."""
    with reader('dpkg-deb', '-f', path, 'Package') as run:
        package = run.stdout.read(200).decode(errors='replace').strip()
    if not package:
        return None
    with reader('dpkg-deb', '--fsys-tarfile', path) as run:
        try:
            with tarfile.open(fileobj=run.stdout, mode='r|') as packed:
                for member in packed:
                    if not member.isfile() or not re.fullmatch(r'(\./)?usr/share/applications/[^/]+\.desktop',
                                                               member.name):
                        continue
                    text = packed.extractfile(member).read(65536).decode(errors='replace')
                    text = text.partition('[Desktop Entry]')[2].split('\n[')[0]
                    name = re.search(r'^Name=(.+)$', text, re.M)
                    if name and not re.search(r'^(NoDisplay=true|Categories=.*Settings)', text, re.M):
                        return name.group(1)
        except (tarfile.TarError, OSError, EOFError):
            pass
        finally:
            run.kill()
    return re.sub(r'[-_]+', ' ', re.sub(r'-(stable|bin|desktop)$', '', package)).title()


def image_name(path):
    """An AppImage's name is in its file name, before version and system."""
    stem = os.path.basename(path)[:-len('.appimage')]
    return re.split(r'[-_ ]v?\d|[-_.]x86|[-_.]amd64|[-_.]linux', stem, flags=re.I)[0].replace('_', ' ')


def ref_name(path):
    """The app's name in a .flatpakref, if it is one of Flathub's."""
    with reader('head', '-c', '16384', path) as run:
        lines = dict(line.strip().partition('=')[::2] for line in run.stdout.read().decode(errors='replace').split('\n'))
    if lines.get('Url', '').rstrip('/') + '/' != FLATHUB or not lines.get('Name'):
        return None
    return lines['Name'].rpartition('.')[2]


class Offers:
    def __init__(self):
        shutil.rmtree(PLACE, ignore_errors=True)
        os.makedirs(PLACE)
        self.number = 0

    def make(self, path):
        kind, what = 1, extension(path)
        if what in FOREIGN:
            kind, name = 2, FOREIGN[what]
        elif what == '.deb':
            name = deb_name(path)
        elif what == '.flatpakref':
            name = ref_name(path)
            if not name:
                kind, name = 2, 'another app shop'
        else:
            name = image_name(path)
        if not name:
            kind, name = 3, 'damaged'
        self.number += 1
        os.symlink(path, '%s/%d' % (PLACE, self.number))
        megabytes = max(1, os.path.getsize(path) >> 20)
        lines = (str(self.number), str(kind), str(megabytes), plain(name, 40) or 'this app',
                 plain(os.path.basename(path), 60))
        with open(PLACE + '/new', 'w') as out:
            out.write('\n'.join(lines) + '\n')
        os.replace(PLACE + '/new', PLACE + '/current')
        print('AEROS_LINUX_OFFER kind=%d type=%s' % (kind, what), flush=True)


def look():
    """The size of every file in the folders that could be an app."""
    found, seen = {}, set()
    for folder in map(os.path.realpath, FOLDERS):
        if folder in seen:
            continue
        seen.add(folder)
        try:
            names = set(os.listdir(folder))
        except OSError:
            continue
        for name in names:
            if extension(name) not in APPS and extension(name) not in FOREIGN:
                continue
            if any(name + part in names for part in PARTS):
                continue
            try:
                found[folder + '/' + name] = os.path.getsize(folder + '/' + name)
            except OSError:
                pass
    return found


def asked():
    """The file AerOS wants offered, if any."""
    try:
        with open(PLACE + '/ask', errors='replace') as ask:
            wanted = os.path.realpath(SHARED + '/' + ask.read().strip())
        os.remove(PLACE + '/ask')
    except OSError:
        return None
    return wanted if wanted.startswith(SHARED + '/') and os.path.isfile(wanted) else None


def main():
    offers = Offers()
    # What is there already was offered before.
    offered, growing = look(), {}
    while True:
        time.sleep(1.5)
        now = look()
        ready = []
        for path, size in now.items():
            if offered.get(path) == size:
                continue
            # The same size twice, and not the empty place a browser keeps.
            if size and growing.get(path) == size:
                ready.append(path)
                offered[path] = size
            growing[path] = size
        offered = {path: size for path, size in offered.items() if path in now}
        growing = {path: size for path, size in growing.items() if path in now}
        wanted = asked()
        for path in ([wanted] if wanted else []) + ready:
            try:
                offers.make(path)
            except OSError as error:
                print('AEROS_LINUX_OFFER error=%s' % error, flush=True)


main()
