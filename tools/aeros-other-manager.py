#!/usr/bin/python3
"""Stands in for the app installers of other kinds of Linux (snap, pacman,
dnf, yum, zypper, brew): finds the app for apt or from its maker and
installs that. Under the name flatpak it is the real Flatpak, set up when first
used. Installed under each of those names in /usr/local/bin."""
import os
import subprocess
import sys

# What apps are called elsewhere: a Debian package, or vendor:NAME
# (tools/aeros-install.py).
NAMES = {
    'code': 'vendor:vscode', 'visual-studio-code': 'vendor:vscode', 'visual-studio-code-bin': 'vendor:vscode',
    'com.visualstudio.code': 'vendor:vscode', 'discord': 'vendor:discord', 'com.discordapp.discord': 'vendor:discord',
    'spotify': 'vendor:spotify', 'spotify-launcher': 'vendor:spotify', 'com.spotify.client': 'vendor:spotify',
    'obsidian': 'vendor:obsidian', 'md.obsidian.obsidian': 'vendor:obsidian', 'google-chrome': 'vendor:chrome',
    'google-chrome-stable': 'vendor:chrome', 'com.google.chrome': 'vendor:chrome', 'chrome': 'vendor:chrome',
    'telegram-desktop': 'vendor:telegram', 'org.telegram.desktop': 'vendor:telegram',
    'libreoffice-fresh': 'libreoffice', 'libreoffice-still': 'libreoffice', 'python': 'python3', 'nodejs-lts': 'nodejs',
    'org.videolan.vlc': 'vlc', 'org.gimp.gimp': 'gimp', 'firefox': 'firefox-esr', 'gcc-c++': 'g++',
    'base-devel': 'build-essential', 'python-pip': 'python3-pip', 'docker': 'docker.io',
}
INSTALL = {'install', '-S', '-Sy', '-Syu', '-Syy', '-Syyu', 'in', 'add'}
REMOVE = {'remove', 'uninstall', '-R', '-Rs', '-Rns', 'erase', 'rm'}


def flatpak(words):
    """The terminal is root; an app is started as the user, like from Apps, so
    it has their files, the graphics chip and sound."""
    verb = next((word for word in words if not word.startswith('-')), None)
    if verb is None or verb in ('install', 'search', 'run', 'update', 'list', 'remotes', 'remote-ls'):
        code = subprocess.call(['aeros-install', 'flathub'])
        if code:
            return code
    if verb == 'run' and '--command' not in ' '.join(words):
        app = next((word for word in words[words.index('run') + 1:] if not word.startswith('-')), '')
        if '/' not in app and os.path.exists('/usr/share/applications/%s.desktop' % app):
            subprocess.Popen(['aeros-run', app + '.desktop'], start_new_session=True,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            print('Opening %s in its own window.' % app)
            return 0
    code = subprocess.call(['/usr/bin/flatpak', *words])
    if verb in ('install', 'uninstall', 'remove'):
        subprocess.call(['aeros-app-entries'])
        if verb == 'install' and code == 0:
            subprocess.call(['aeros-install', 'flathub-sound'])
    return code


def main():
    me, words = os.path.basename(sys.argv[0]), sys.argv[1:]
    if me == 'flatpak':
        return flatpak(words)
    verb = next((word for word in words if word in INSTALL | REMOVE), None)
    names = [word for word in words if word != verb and not word.startswith('-') and word not in ('flathub', 'cask')]
    if not verb or not names:
        print('This Linux installs apps with apt, not %s.\n  apt search WORD\n  apt install NAME' % me)
        return 1
    names = [NAMES.get(name.lower(), name.lower()) for name in names]
    makers = [name for name in names if name.startswith('vendor:')]
    debian = [name for name in names if not name.startswith('vendor:')]
    if verb in REMOVE:
        # A maker's package has the app's own name.
        owned = {'vendor:vscode': 'code', 'vendor:chrome': 'google-chrome-stable', 'vendor:spotify': 'spotify-client'}
        return subprocess.call(['apt', 'remove', *debian, *(owned.get(name, name[7:]) for name in makers)])
    code = 0
    for name in makers:
        print('Getting %s from its maker ...' % name[7:], flush=True)
        done = subprocess.run(['aeros-install', name], capture_output=True, text=True)
        with open('/tmp/aeros-install.log', errors='replace') as log:
            lines = log.read().split('\n')
        print(next((line[8:] for line in reversed(lines) if line.startswith('RESULT: ')), done.stderr))
        code |= 'DONE' not in lines
    if debian:
        print('This Linux uses apt: apt install ' + ' '.join(debian), flush=True)
        code |= subprocess.call(['apt', 'install', *debian])
    return code


sys.exit(main())
