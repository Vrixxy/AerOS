#!/usr/bin/python3
"""Starts an installed app from its .desktop file as an ordinary user:
Chrome and the many apps built on it refuse to run as root, and an app has no
business being it. Its settings are kept in a home on the data area.
Installed as /usr/local/bin/aeros-run.

  aeros-run ID.desktop [FILE or web address]
"""
import os
import re
import shlex
import socket
import subprocess
import sys

USER, NAME = 1000, 'aeros'
DISPLAY = os.environ.get('DISPLAY', ':0')
RUNTIME = '/tmp/aeros-user'
SHARED = '/run/aeros-home'
LARGE_TEXT = '/usr/share/aeros/large-text'
CHIP, CHIP_WORKS = '/dev/dri/renderD128', '/run/data/gpu-works'
FOLDERS = ('Documents', 'Downloads', 'Pictures', 'Music', 'Videos', 'Desktop', 'Notes')
# What the shared folders are called in user-dirs.dirs.
PLACES = {'DOCUMENTS': 'Documents', 'DOWNLOAD': 'Downloads', 'PICTURES': 'Pictures', 'MUSIC': 'Music',
          'VIDEOS': 'Videos', 'DESKTOP': 'Desktop'}


def with_file(words, file):
    """`words` with the file where the app wants it (%f, %u ...), or without."""
    placed, done = [], file is None
    for word in words:
        if re.fullmatch(r'%[fFuU]', word):
            if not done:
                placed.append(file)
            done = True
        elif not re.fullmatch(r'%[a-zA-Z]|@@u?', word):
            placed.append(re.sub(r'%[a-zA-Z]', '', word))
    return placed if done or not placed else placed + [file]


def command_of(name, document=None):
    """The program and arguments of a .desktop file."""
    if '/' in name or not name.endswith('.desktop'):
        sys.exit('not an app: ' + name)
    for folder in ('/usr/share/applications', '/usr/local/share/applications'):
        try:
            with open('%s/%s' % (folder, name), errors='replace') as file:
                lines = file.read().split('\n')
        except OSError:
            continue
        fields, inside = {}, False
        for line in lines:
            if line.startswith('['):
                inside = line.strip() == '[Desktop Entry]'
            elif inside:
                key, _, value = line.partition('=')
                fields.setdefault(key.strip(), value.strip())
        words = with_file(shlex.split(fields.get('Exec', '')), document)
        if words and fields.get('Terminal') == 'true':
            words = ['/usr/local/bin/aeros-terminal', '--run', fields.get('Name') or name, *words]
        if words:
            return words
    sys.exit('not installed: ' + name)


def account():
    """The user, made once (these files are on the writable layer), and
    their home."""
    for path, line in (('/etc/passwd', '%s:x:%d:%d:AerOS:/run/data/home:/bin/sh' % (NAME, USER, USER)),
                       ('/etc/group', '%s:x:%d:' % (NAME, USER))):
        with open(path) as file:
            if any(entry.split(':')[2:3] == [str(USER)] for entry in file):
                continue
        with open(path, 'a') as file:
            file.write(line + '\n')
    home = '/run/data/home' if os.path.ismount('/run/data') else '/tmp/home-' + NAME
    for folder in (home, RUNTIME):
        os.makedirs(folder, exist_ok=True)
        os.chown(folder, USER, USER)
        os.chmod(folder, 0o700)
    return home


def scale():
    """150% on a screen with many small pixels, as Firefox has it."""
    try:
        with open('/sys/class/graphics/fb0/virtual_size') as size:
            wide = int(size.read().split(',')[0])
    except (OSError, ValueError):
        return 1.0
    return 1.5 if wide >= 2400 else 1.0


def settle_in(home, zoom):
    """Shared folders and the text size, where the apps look for them."""
    for name in FOLDERS:
        shared, link = '%s/%s' % (SHARED, name), '%s/%s' % (home, name)
        if os.path.isdir(shared) and not os.path.lexists(link):
            os.symlink(shared, link)
    config = home + '/.config'
    files = {config + '/user-dirs.dirs': ''.join(
        'XDG_%s_DIR="$HOME/%s"\n' % pair for pair in PLACES.items() if os.path.isdir(home + '/' + pair[1]))}
    # PulseAudio (installed when an app needs it) on AerOS's sound card:
    # 48 kHz 16-bit stereo written the plain way; no udev to look it up.
    files[config + '/pulse/default.pa'] = (
        '.fail\nload-module module-alsa-sink device=hw:0,0 sink_name=aeros mmap=0 tsched=0 '
        'format=s16le rate=48000 channels=2\nload-module module-native-protocol-unix\n'
        'set-default-sink aeros\n.nofail\nload-module module-stream-restore\n')
    files[config + '/pulse/daemon.conf'] = 'realtime-scheduling = no\nexit-idle-time = 20\n'
    # Debian forbids an app to start the server, and nothing else does here.
    files[config + '/pulse/client.conf'] = 'autospawn = yes\n'
    for version in ('3.0', '4.0'):
        files['%s/gtk-%s/settings.ini' % (config, version)] = (
            '[Settings]\ngtk-xft-dpi=%d\ngtk-application-prefer-dark-theme=1\n' % (96 * 1024 * zoom))
    for path, text in files.items():
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, 'w') as out:
            out.write(text)


def session_bus(environment):
    """One message bus for all apps, started with the first."""
    path = RUNTIME + '/bus'
    environment['DBUS_SESSION_BUS_ADDRESS'] = 'unix:path=' + path
    with socket.socket(socket.AF_UNIX) as probe:
        try:
            probe.connect(path)
            return
        except OSError:
            pass
    if os.path.lexists(path):
        os.remove(path)
    subprocess.run(['dbus-daemon', '--session', '--fork', '--address=unix:path=' + path], env=environment,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def chip():
    """Whether apps draw with the graphics chip: only once gpu-test, which
    leaves CHIP_WORKS, has passed on this computer."""
    if not os.path.exists(CHIP_WORKS):
        return False
    if not os.path.exists(CHIP):
        try:
            with open('/sys/bus/pci/rescan', 'w') as rescan:
                rescan.write('1')
        except OSError:
            return False
        subprocess.run(['modprobe', 'aeros_drm'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return os.path.exists(CHIP)


def chip_plays_video():
    try:
        with open(CHIP_WORKS) as works:
            return 'video' in works.read()
    except OSError:
        return False


def sound_for_boxes(environment):
    """An app from Flathub can't start PulseAudio itself, only use it."""
    if os.path.exists('/usr/bin/pulseaudio'):
        subprocess.run(['pulseaudio', '--start', '--exit-idle-time=300'], env=environment, check=False,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def built_on_chrome(program):
    """Chrome, or an app made with its engine (Electron)."""
    folder = os.path.dirname(os.path.realpath(program))
    places = [folder, os.path.dirname(folder), '/usr/lib/' + os.path.basename(program)]
    return any(os.path.exists(place + '/icudtl.dat') for place in places)


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    file = sys.argv[2] if len(sys.argv) == 3 else None
    if file and file != '--prepare' and not re.match(r'https?://', file):
        file = os.path.abspath(file)
    words = command_of(sys.argv[1], file)
    home, zoom = account(), scale()
    subprocess.run(['xhost', '+si:localuser:' + NAME], env={**os.environ, 'DISPLAY': DISPLAY},
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if os.path.isdir('/dev/snd'):
        for name in os.listdir('/dev/snd'):
            if not os.path.isdir('/dev/snd/' + name):
                os.chmod('/dev/snd/' + name, 0o666)
    # The music island: it needs root to reach AerOS, and gives it up then.
    if os.path.exists('/usr/local/bin/aeros-media'):
        subprocess.Popen(['/usr/local/bin/aeros-media', 'watch'], start_new_session=True, stdin=subprocess.DEVNULL,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    # AerOS's own browser is tuned for drawing without it.
    with_chip = words[0].rsplit('/', 1)[-1] != 'aeros-web' and chip()
    os.setgroups([])
    os.setgid(USER)
    os.setuid(USER)
    os.umask(0o022)
    environment = {
        'HOME': home, 'USER': NAME, 'LOGNAME': NAME, 'SHELL': '/bin/sh', 'DISPLAY': DISPLAY,
        'PATH': '/usr/local/bin:/usr/bin:/bin:/usr/games', 'LANG': 'C.UTF-8',
        'XDG_RUNTIME_DIR': RUNTIME, 'XDG_SESSION_TYPE': 'x11',
        'XDG_DATA_DIRS': '/var/lib/flatpak/exports/share:/usr/local/share:/usr/share',
        'GDK_BACKEND': 'x11', 'QT_QPA_PLATFORM': 'xcb', 'QT_SCALE_FACTOR': '%g' % zoom,
        'NO_AT_BRIDGE': '1', 'GTK_A11Y': 'none', 'GTK_USE_PORTAL': '0', 'BROWSER': 'aeros-firefox',
        # GTK 4 and Qt Quick draw without OpenGL: it only pays off in 3D.
        'GSK_RENDERER': 'cairo', 'QT_QUICK_BACKEND': 'software', 'LIBGL_ALWAYS_SOFTWARE': '1',
        # Dark, like AerOS: GTK 3 and 4, and libadwaita (which reads no theme name).
        'GTK_THEME': 'Adwaita:dark', 'ADW_DEBUG_COLOR_SCHEME': 'prefer-dark',
        'AEROS_SCALE': '%g' % zoom,
    }
    if with_chip:
        # OpenGL on the chip's Vulkan driver; finished frames are copied to
        # the window, as X has no way to share buffers here (no DRI3).
        del environment['LIBGL_ALWAYS_SOFTWARE']
        environment.update(MESA_LOADER_DRIVER_OVERRIDE='zink', LIBGL_KOPPER_DRI2='1', MESA_VK_WSI_DEBUG='sw')
    # GTK takes its text size from GNOME's settings when they are there, and
    # then not from settings.ini. This copy of them has 150% (guest-looks.sh).
    if zoom != 1 and os.path.exists(LARGE_TEXT + '/gschemas.compiled'):
        environment['GSETTINGS_SCHEMA_DIR'] = LARGE_TEXT
    if os.path.isdir('/usr/lib/x86_64-linux-gnu/qt5/plugins/styles') or os.path.isdir(
            '/usr/lib/x86_64-linux-gnu/qt6/plugins/styles'):
        # With the look of the GTK apps (aeros-install adds these).
        environment.update(QT_QPA_PLATFORMTHEME='gtk3', QT_STYLE_OVERRIDE='adwaita-dark')
    settle_in(home, zoom)
    session_bus(environment)
    candidates = [words[0]] if '/' in words[0] else [place + '/' + words[0] for place in environment['PATH'].split(':')]
    program = next((path for path in candidates if os.access(path, os.X_OK)), words[0])
    if built_on_chrome(program):
        words[1:1] = ['--no-first-run', '--no-default-browser-check', '--password-store=basic', '--force-dark-mode']
        if with_chip:
            words.insert(1, '--ignore-gpu-blocklist')
            if chip_plays_video():
                words.insert(1, '--enable-features=AcceleratedVideoDecodeLinuxGL')
        if zoom != 1:
            words.insert(1, '--force-device-scale-factor=%g' % zoom)
    if program == '/usr/bin/flatpak':
        sound_for_boxes(environment)
    os.chdir(home)
    try:
        os.execve(program, words, environment)
    except OSError as error:
        sys.exit('%s: %s' % (program, error))


main()
