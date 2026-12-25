#!/usr/bin/python3
"""Installs apps in AerOS's Linux, for the Store and for files a browser
downloaded. Installed as /usr/local/bin/aeros-install.

  aeros-install PACKAGE...     Debian packages
  aeros-install vendor:NAME    an app from its maker's own site (VENDORS)
  aeros-install offer:NUMBER   the downloaded file the user said yes to
                               (aeros-downloads put it in /run/aeros-offer)
  aeros-install flatpak:ID     an app from Flathub
  aeros-install flathub        only Flatpak itself, for a terminal's flatpak
  aeros-install lists          only the list of apps, for a terminal's apt
  aeros-install parts          only what every app with a window needs

aeros-agent passes on the log: the last line is DONE or FAILED once it is
over, "RESULT: ..." is what the user reads. The end of the log also goes to
the console (GUEST.LOG).
"""
import fcntl
import glob
import html
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import time
import urllib.request

LOG = '/tmp/aeros-install.log'
PERCENT = '/tmp/aeros-install.percent'
ENDED = '/tmp/aeros-install.ended'
# Why the last install failed, kept for the log of the next start.
WHY = '/run/data/install-failed'
WORK = '/var/cache/aeros'
MARK = '/var/lib/apt/aeros-updated'
# Seconds until the list of apps is downloaded again.
LISTS_LAST = 36 * 3600
APPS = '/usr/share/applications'
FLATPAK, FLATHUB = '/usr/bin/flatpak', 'https://dl.flathub.org/repo/'
# Where Flatpak keeps its apps, and the entries of those.
BOXES = '/var/lib/flatpak/app/'
BOXED = '/var/lib/flatpak/exports/share/applications/'
APP_ID = re.compile(r'[A-Za-z0-9_][A-Za-z0-9_-]*(\.[A-Za-z0-9_][A-Za-z0-9_-]*){2,}')
# How many .desktop files the system itself has there.
OWN_APPS = 8
USER = 1000
# No _apt user in this small system; signatures are checked with gpgv. The
# clock can be days off the mirror's, so the lists' dates are not checked.
APT = ['-o', 'APT::Sandbox::User=root', '-o', 'APT::Key::GPGVCommand=/usr/bin/gpgv',
       '-o', 'Acquire::Check-Date=false', '-o', 'Acquire::Check-Valid-Until=false',
       '-o', 'Acquire::Retries=3', '-o', 'Dpkg::Options::=--force-confdef',
       '-o', 'Dpkg::Options::=--force-confold']
NO_SPACE = 'There is not enough space left for Linux apps.'
NO_NETWORK = 'The download failed. Check the internet connection.'
NO_ROOM_ERRNO = 28


class Failed(Exception):
    """Why an install can't go on, in words for the user."""


def log(text):
    with open(LOG, 'a') as out:
        out.write(text + '\n')


def percent(value):
    with open(PERCENT + '.new', 'w') as out:
        out.write('%d\n' % value)
    os.replace(PERCENT + '.new', PERCENT)


def count_ended(good):
    """Tells two installs apart that end alike within a moment."""
    try:
        with open(ENDED) as before:
            count = int(before.read().split()[0])
    except (OSError, ValueError, IndexError):
        count = 0
    with open(ENDED + '.new', 'w') as out:
        out.write('%d %d\n' % (count + 1, good))
    os.replace(ENDED + '.new', ENDED)


def reason(output):
    """What went wrong, from apt's output."""
    text = output.lower()
    if any(words in text for words in ('enough free space', 'no space left', 'enough disk space')):
        return NO_SPACE
    if any(words in text for words in ('failed to fetch', 'could not resolve', 'temporary failure resolving',
                                       'could not connect', 'network is unreachable', 'connection timed out')):
        return NO_NETWORK
    if 'does not match system' in text or 'wrong architecture' in text:
        return 'It is made for another kind of processor.'
    if 'unable to locate package' in text or 'no installation candidate' in text:
        return 'It was not found in the list of apps.'
    if 'unmet dependencies' in text or 'held broken packages' in text:
        return 'It needs something this Linux does not have.'
    return 'Something went wrong. The details are in GUEST.LOG.'


def apt(*arguments, span=None):
    """Runs apt-get; `span` is the part of the progress bar it fills."""
    options, status, write_end = list(APT), None, None
    if span:
        read_end, write_end = os.pipe()
        status = os.fdopen(read_end, errors='replace')
        options += ['-o', 'APT::Status-Fd=%d' % write_end]
    with open(LOG, 'ab') as out:
        start = out.seek(0, 2)
        run = subprocess.Popen(['/usr/bin/apt-get', *options, *arguments], stdin=subprocess.DEVNULL, stdout=out, stderr=out,
                               pass_fds=[write_end] if span else [])
        if span:
            os.close(write_end)
            low, high = span
            middle = (low + high) / 2
            for line in status:
                part = line.split(':')
                if len(part) < 4 or part[0] not in ('dlstatus', 'pmstatus'):
                    continue
                try:
                    done = min(max(float(part[2]), 0), 100) / 100
                except ValueError:
                    continue
                if part[0] == 'dlstatus':
                    percent(low + (middle - low) * done)
                else:
                    percent(middle + (high - middle) * done)
            status.close()
        code = run.wait()
    with open(LOG, 'rb') as whole:
        whole.seek(start)
        return code, whole.read().decode(errors='replace')


def packages():
    """Every package Linux knows, with its state."""
    found = subprocess.run(['dpkg-query', '-W', '-f=${db:Status-Status} ${Package}\n'], capture_output=True, text=True)
    pairs = [line.split(' ', 1) for line in found.stdout.splitlines() if ' ' in line]
    return [(name, state) for state, name in pairs if state not in ('not-installed', 'config-files')]


def unfinished():
    """Packages an install left half way."""
    return [name for name, state in packages() if state != 'installed']


def mend():
    """Finishes what a power-off cut short: until then apt refuses every
    install."""
    if not unfinished() and not os.listdir('/var/lib/dpkg/updates'):
        return
    log('finishing an earlier install')
    with open(LOG, 'ab') as out:
        subprocess.run(['dpkg', '--force-confdef', '--force-confold', '--configure', '-a'],
                       stdin=subprocess.DEVNULL, stdout=out, stderr=out)
    apt('install', '-y', '-f', '--no-install-recommends')
    # What can't be finished must not stand in the way of everything else.
    broken = unfinished()
    if broken:
        with open(LOG, 'ab') as out:
            subprocess.run(['dpkg', '--purge', '--force-remove-reinstreq', *broken],
                           stdin=subprocess.DEVNULL, stdout=out, stderr=out)
        apt('install', '-y', '-f', '--no-install-recommends')


def known(package):
    """Whether a package is in the list of apps."""
    return subprocess.run(['apt-cache', *APT, 'show', package], stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL).returncode == 0


def lists_fresh():
    there = bool(glob.glob('/var/lib/apt/lists/*_Packages*'))
    return there and os.path.exists(MARK) and 0 <= time.time() - os.path.getmtime(MARK) < LISTS_LAST


def update_lists(again=False):
    """Debian's list of apps: there, and not much older than a day. Lists that
    failed to download must not count as done: every later install would fail
    with "unable to locate"."""
    if lists_fresh() and not again:
        return
    output = ''
    for attempt in range(3):
        if attempt:
            time.sleep(5)
        log('updating package lists')
        code, output = apt('update', '--error-on=any', '-o', 'Acquire::Languages=none')
        if code == 0:
            open(MARK, 'w').close()
        # An old list, or another source that doesn't answer, is good enough.
        if glob.glob('/var/lib/apt/lists/*_Packages*'):
            return
    raise Failed(reason(output + ' failed to fetch'))


def shared_parts():
    """What nearly every app needs and the small system goes without: software
    OpenGL (its files were taken out, so apt thinks they are there), and the
    part that draws SVG icons, which packages only recommend."""
    parts = [] if installed('librsvg2-common') else ['librsvg2-common']
    if not glob.glob('/usr/lib/x86_64-linux-gnu/libgallium*.so'):
        parts += ['mesa-libgallium', 'libgl1-mesa-dri', 'libllvm19', 'libz3-4']
    return parts


def install(*what, span=(5, 100)):
    update_lists()
    if not all(name.startswith('/') or known(name) for name in what):
        raise Failed('It was not found in the list of apps.')
    extra = shared_parts()
    again = ['--reinstall'] if extra else []
    command = ('install', '-y', '--no-install-recommends', '--allow-downgrades', *again, *what, *extra)
    log('installing ' + ' '.join(what))
    before = {name for name, _ in packages()}
    code, output = apt(*command, span=span)
    if code != 0 and '404' in output:
        # The list is older than the files on the server.
        update_lists(again=True)
        code, output = apt(*command, span=span)
    if code == 0:
        match_looks()
        return
    # A package left half installed would make every later install fail, and
    # the parts of an app without the app leave a button that opens nothing.
    mend()
    left = [name for name, _ in packages() if name not in before]
    if left:
        apt('purge', '-y', *left)
    raise Failed(reason(output))


def match_looks():
    """Qt apps look like the others with these; without them, like 2005."""
    for toolkit, extra in (('libqt5widgets5t64', ('adwaita-qt', 'qt5-gtk-platformtheme')),
                           ('libqt6widgets6', ('adwaita-qt6', 'qt6-gtk-platformtheme'))):
        if installed(toolkit) and not all(map(installed, extra)):
            apt('install', '-y', '--no-install-recommends', *extra)


def installed(package):
    state = subprocess.run(['dpkg-query', '-W', '-f=${db:Status-Status}', package], capture_output=True, text=True)
    return state.stdout == 'installed'


def package_of(deb):
    found = subprocess.run(['dpkg-deb', '-f', deb, 'Package'], capture_output=True, text=True)
    return found.stdout.strip()


def fetch(url):
    """An open download; https only, with the server's certificate checked."""
    if not url.startswith('https://'):
        raise Failed('Its download is not secure.')
    log('downloading ' + url)
    request = urllib.request.Request(url, headers={'User-Agent': 'Mozilla/5.0 (X11; Linux x86_64)'})
    source = urllib.request.urlopen(request, timeout=60)
    if not source.url.startswith('https://'):
        source.close()
        raise Failed('Its download is not secure.')
    return source


def download(url, target, span):
    os.makedirs(WORK, exist_ok=True)
    low, high = span
    with fetch(url) as source, open(target, 'wb') as out:
        total = int(source.headers.get('Content-Length') or 0)
        done = 0
        while chunk := source.read(1 << 18):
            out.write(chunk)
            done += len(chunk)
            if total:
                percent(low + (high - low) * done / total)
        if total and done != total:
            raise Failed('The download stopped half way. Try again.')
    return target


def page(url):
    with fetch(url) as source:
        return source.read(8 << 20).decode(errors='replace')


def spotify():
    base = 'https://repository.spotify.com/pool/non-free/s/spotify-client/'
    files = set(re.findall(r'spotify-client_[\w.+~-]+_amd64\.deb', html.unescape(page(base))))
    if not files:
        raise Failed('Spotify has no download for Linux right now.')
    return base + max(files, key=lambda name: [int(n) for n in re.findall(r'\d+', name.split('_')[1])[:4]])


def obsidian():
    release = json.loads(page('https://api.github.com/repos/obsidianmd/obsidian-releases/releases/latest'))
    for asset in release.get('assets', []):
        if asset.get('name', '').endswith('_amd64.deb'):
            return asset['browser_download_url']
    raise Failed('Obsidian has no download for Linux right now.')


VENDORS = {
    'chrome': 'https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb',
    'discord': 'https://discord.com/api/download?platform=linux&format=deb',
    'vscode': 'https://update.code.visualstudio.com/latest/linux-deb-x64/stable',
    'spotify': spotify,
    'obsidian': obsidian,
    'telegram': 'https://telegram.org/dl/desktop/linux',
}


def telegram(archive):
    """Telegram comes as a folder, not as a package."""
    target = '/opt/Telegram'
    shutil.rmtree(target, ignore_errors=True)
    with tarfile.open(archive) as packed:
        packed.extractall('/opt', filter='data')
    # It updates itself there.
    subprocess.run(['chown', '-R', '%d:%d' % (USER, USER), target], check=True)
    write_entry('org.telegram.desktop', 'Telegram', target + '/Telegram', 'Network;')


def write_entry(stem, name, command, categories):
    """An entry in the list of apps, for something that isn't a package."""
    with open('%s/%s.desktop' % (APPS, stem), 'w') as out:
        out.write('[Desktop Entry]\nType=Application\nName=%s\nExec=%s\nCategories=%s\n' % (name, command, categories))


def entry(path):
    """The name of a .desktop file's app, or None if it isn't one to show."""
    fields, inside = {}, False
    try:
        with open(path, errors='replace') as lines:
            for line in lines:
                if line.startswith('['):
                    inside = line.strip() == '[Desktop Entry]'
                elif inside:
                    key, _, value = line.strip().partition('=')
                    fields.setdefault(key, value)
    except OSError:
        return None
    if fields.get('Type') != 'Application' or 'true' in (fields.get('NoDisplay'), fields.get('Hidden')):
        return None
    if 'Settings' in fields.get('Categories', ''):
        return None
    return fields.get('Name')


def names_of(package):
    listed = subprocess.run(['dpkg', '-L', package], capture_output=True, text=True).stdout.split('\n')
    found = [entry(path) for path in listed if path.startswith(APPS) and path.endswith('.desktop')]
    return [name for name in found if name]


def install_appimage(path):
    """Unpacks an AppImage (it can't mount itself here) and lists it."""
    with open(path, 'rb') as head:
        if head.read(4) != b'\x7fELF':
            raise Failed('The file is damaged. Download it again.')
    room = WORK + '/appimage'
    shutil.rmtree(room, ignore_errors=True)
    os.makedirs(room)
    os.chown(room, USER, USER)
    image = room + '/app'
    shutil.copyfile(path, image)
    os.chmod(image, 0o755)
    percent(50)
    with open(LOG, 'ab') as out:
        done = subprocess.run([image, '--appimage-extract'], cwd=room, user=USER, group=USER, extra_groups=[],
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=out)
    tree = room + '/squashfs-root'
    if done.returncode != 0 or not os.path.exists(tree + '/AppRun'):
        raise Failed('It could not be unpacked. The file may be damaged.')
    os.remove(image)
    percent(80)
    found = [name for name in map(entry, glob.glob(tree + '/*.desktop')) if name]
    name = found[0] if found else os.path.basename(path).rsplit('.', 1)[0]
    name = re.sub(r'[^\w .+-]', '', name).strip()[:40] or 'App'
    stem = 'aeros-' + (re.sub(r'[^a-z0-9]+', '-', name.lower()).strip('-') or 'app')
    target = '/opt/' + stem
    shutil.rmtree(target, ignore_errors=True)
    shutil.move(tree, target)
    os.chmod(target, 0o755)
    write_entry(stem, name, target + '/AppRun', 'Utility;')
    return name


def flatpak(*arguments, span=None):
    """Runs Flatpak without questions; its output goes to the log. It says
    nothing a progress bar could use, so that only shows which half it is in."""
    home = '/run/aeros-flatpak'
    os.makedirs(home, mode=0o700, exist_ok=True)
    if span:
        percent(sum(span) // 2)
    done = subprocess.run([FLATPAK, *arguments], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, text=True, errors='replace', env={**os.environ, 'HOME': home})
    log(done.stdout)
    return done.returncode, done.stdout


def flathub():
    """Gets Flatpak when an app from there is first asked for. Flathub's own
    address and key are used, never those of a downloaded file."""
    if not os.path.exists(FLATPAK):
        update_lists()
        code, output = apt('install', '-y', '--no-install-recommends', 'flatpak')
        if code != 0:
            mend()
            raise Failed(reason(output))
    code, output = flatpak('remote-add', '--if-not-exists', 'flathub', FLATHUB + 'flathub.flatpakrepo')
    if code != 0:
        raise Failed(reason(output))


def boxed_sound():
    """Apps from Flathub can only play through PulseAudio."""
    if os.path.exists('/usr/bin/pulseaudio'):
        return
    update_lists()
    code, output = apt('install', '-y', '--no-install-recommends', 'pulseaudio')
    if code != 0:
        log('no sound server: ' + reason(output))


def install_flatpak(app):
    if not APP_ID.fullmatch(app):
        raise Failed('AerOS does not know this app.')
    flathub()
    code, output = flatpak('install', '-y', '--noninteractive', 'flathub', app, span=(10, 90))
    if code != 0:
        raise Failed(reason(output))
    boxed_sound()
    subprocess.run(['aeros-app-entries'], check=False)
    return ready(entry_fields(BOXED + app + '.desktop').get('Name', app)[:40])


def app_of_ref(path):
    """The app a .flatpakref names, if it is one of Flathub's."""
    with open(path, errors='replace') as file:
        lines = dict(line.strip().partition('=')[::2] for line in file.read(1 << 14).split('\n'))
    if lines.get('Url', '').rstrip('/') + '/' != FLATHUB:
        raise Failed('It is not from Flathub.')
    return lines.get('Name', '')


def ready(name):
    return name + ' is ready. Open it from Apps.'


def install_deb(deb, span):
    package = package_of(deb)
    if not package:
        raise Failed('The file is damaged. Download it again.')
    os.makedirs(WORK, exist_ok=True)
    # apt wants a plain name that ends in .deb.
    link = WORK + '/chosen.deb'
    os.symlink(deb, link)
    install(link, span=span)
    sound_server()
    names = names_of(package)
    if names:
        return ready(names[0])
    return 'It is installed. It has no window: use it in the AerDeb Terminal.'


def remove(desktop):
    """Deletes an app the user installed. What came with AerOS's Linux (on
    the read-only root, seen without the install layers) stays."""
    if '/' not in desktop:
        desktop = APPS + '/' + desktop
    path = os.path.join(os.path.realpath(os.path.dirname(desktop)), os.path.basename(desktop))
    if not path.startswith(APPS + '/') or not path.endswith('.desktop') or not os.path.isfile(path):
        raise Failed('AerOS does not know this app.')
    # A link aeros-app-entries made: the package owns the file it points to.
    path = os.path.realpath(path)
    base = '/run/aeros-base'
    os.makedirs(base, exist_ok=True)
    if not os.path.ismount(base):
        subprocess.run(['mount', '--bind', '/', base], check=False)
        subprocess.run(['mount', '-o', 'remount,bind,ro', base], check=False)
    if not os.path.ismount(base) or os.path.lexists(base + path):
        raise Failed('This app came with AerOS and stays.')
    name, command = 'The app', ''
    with open(path, errors='replace') as entry:
        for line in entry:
            if line.startswith('Name=') and name == 'The app':
                name = line[5:].strip()[:40] or name
            elif line.startswith('Exec=') and not command:
                command = line[5:].strip()
    percent(10)
    program = command.split(' ')[0]
    if path.startswith(BOXES):
        code, output = flatpak('uninstall', '-y', '--noninteractive', path[len(BOXES):].split('/')[0], span=(10, 90))
        if code != 0:
            raise Failed(reason(output))
        # The big shared parts, once no app is left that needs them.
        flatpak('uninstall', '-y', '--noninteractive', '--unused')
        subprocess.run(['aeros-app-entries'], check=False)
    elif program.startswith('/opt/aeros-'):
        shutil.rmtree('/opt/' + program.split('/')[2], ignore_errors=True)
        os.remove(path)
    else:
        owner = subprocess.run(['dpkg-query', '-S', path], capture_output=True, text=True)
        package = owner.stdout.split(': ')[0].split(',')[0].strip() if owner.returncode == 0 else ''
        if not package or not re.fullmatch(r'[a-z0-9][a-z0-9.+:-]*', package):
            raise Failed('AerOS could not tell which package this app is.')
        code, output = apt('purge', '-y', package, span=(10, 100))
        if code != 0:
            raise Failed(reason(output))
    return name + ' was deleted.'


def run(arguments):
    first = arguments[0]
    if first.startswith('remove:'):
        return remove(first[7:])
    if first.startswith('flatpak:'):
        return install_flatpak(first[8:])
    if first.startswith('vendor:'):
        vendor = first[7:]
        source = VENDORS.get(vendor)
        if source is None:
            raise Failed('AerOS does not know this app.')
        url = source() if callable(source) else source
        if vendor == 'telegram':
            telegram(download(url, WORK + '/telegram.tar.xz', (0, 70)))
            install('libgl1', span=(70, 100))
            return ready('Telegram')
        return install_deb(download(url, WORK + '/%s.deb' % vendor, (0, 45)), (45, 100))
    if first.startswith('offer:'):
        path = os.path.realpath('/run/aeros-offer/%d' % int(first[6:]))
        if path.lower().endswith('.flatpakref'):
            return install_flatpak(app_of_ref(path))
        if path.lower().endswith('.appimage'):
            install('libgl1', span=(0, 40))
            return ready(install_appimage(path))
        return install_deb(path, (0, 100))
    install(*arguments)
    names = names_of(first)
    return ready(names[0] if names else 'The app')


def program_of(desktop):
    """The file an app entry starts, or None."""
    words = entry_fields(desktop).get('Exec', '').split()
    if not words:
        return None
    if '/' in words[0]:
        return os.path.realpath(words[0])
    for folder in ('/usr/local/bin', '/usr/bin', '/bin', '/usr/games'):
        if os.access(folder + '/' + words[0], os.X_OK):
            return os.path.realpath(folder + '/' + words[0])
    return None


def entry_fields(path):
    fields, inside = {}, False
    try:
        with open(path, errors='replace') as lines:
            for line in lines:
                if line.startswith('['):
                    inside = line.strip() == '[Desktop Entry]'
                elif inside:
                    key, _, value = line.strip().partition('=')
                    fields.setdefault(key, value)
    except OSError:
        pass
    return fields


def plays_only_through_pulse(program):
    """An app that talks to PulseAudio and has no plain sound output of its
    own (Spotify): without the server it cannot play anything."""
    try:
        with open(program, 'rb') as file:
            data = file.read(400 << 20)
    except OSError:
        return False
    return b'pa_context_connect' in data and b'snd_pcm_open' not in data


def sound_server():
    """Installs PulseAudio, into the app space, once an app needs it."""
    if os.path.exists('/usr/bin/pulseaudio'):
        return
    programs = {program_of(path) for path in glob.glob(APPS + '/*.desktop')}
    if not any(program and plays_only_through_pulse(program) for program in programs):
        return
    print('Getting the sound server some apps need ...', flush=True)
    update_lists()
    code, output = apt('install', '-y', '--no-install-recommends', 'pulseaudio')
    if code != 0:
        raise Failed(reason(output))


def for_terminal(what):
    """The steps tools/aeros-apt.sh adds around Debian's apt, and
    tools/aeros-other-manager.py around Flatpak."""
    if what == 'flathub':
        if not os.path.exists(FLATPAK):
            print('Getting Flatpak ...', flush=True)
        flathub()
        return
    if what == 'flathub-sound':
        boxed_sound()
        return
    if what == 'lists':
        if not lists_fresh():
            print('Getting the list of apps ...', flush=True)
        update_lists()
        return
    missing = shared_parts()
    # A command line tool needs none of it.
    if missing and (installed('libgtk-4-1') or installed('libqt5widgets5t64') or installed('libqt6widgets6')
                    or len(glob.glob(APPS + '/*.desktop')) > OWN_APPS):
        print('Getting what apps with a window need ...', flush=True)
        apt('install', '-y', '--no-install-recommends', '--reinstall', *missing)
    match_looks()
    sound_server()


def tell_console(lines):
    try:
        with open('/dev/console', 'w') as console:
            console.writelines('  %s\n' % line.rstrip('\n')[:200] for line in lines)
    except OSError:
        pass


def remember(lines):
    """Chrome's messages push an install's out of GUEST.LOG within minutes."""
    try:
        if lines:
            with open(WHY, 'w') as out:
                out.writelines(lines)
        elif os.path.exists(WHY):
            os.remove(WHY)
    except OSError:
        pass


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    os.environ.update(DEBIAN_FRONTEND='noninteractive', LC_ALL='C.UTF-8')
    lock = open('/run/aeros-install.lock', 'w')
    fcntl.flock(lock, fcntl.LOCK_EX)
    if sys.argv[1] == 'audio':
        # At the start of Linux: an app installed before needs the server.
        told = '/run/aeros-install-told'
        if os.path.exists(WHY) and not os.path.exists(told):
            open(told, 'w').close()
            with open(WHY, errors='replace') as why:
                tell_console(['AEROS_LINUX_INSTALL_BEFORE\n', *why])
        try:
            mend()
            sound_server()
        except Failed as why:
            sys.exit(str(why))
        return
    if sys.argv[1] in ('lists', 'parts', 'flathub', 'flathub-sound'):
        try:
            for_terminal(sys.argv[1])
        except Failed as why:
            sys.exit(str(why))
        return
    open(LOG, 'w').close()
    percent(0)
    log('starting ' + ' '.join(sys.argv[1:]))
    # Nothing may try to start a service: there is no service manager here.
    if not os.path.exists('/usr/sbin/policy-rc.d'):
        with open('/usr/sbin/policy-rc.d', 'w') as policy:
            policy.write('#!/bin/sh\nexit 101\n')
        os.chmod('/usr/sbin/policy-rc.d', 0o755)
    shutil.rmtree(WORK, ignore_errors=True)
    state = 'FAILED'
    try:
        mend()
        result = run(sys.argv[1:])
        state = 'DONE'
    except Failed as why:
        result = str(why)
    except OSError as error:
        log(repr(error))
        result = NO_SPACE if error.errno == NO_ROOM_ERRNO else NO_NETWORK if isinstance(error, (
            urllib.error.URLError, TimeoutError, ConnectionError)) else reason('')
    except Exception as error:  # the log has to end in DONE or FAILED
        log(repr(error))
        result = reason('')
    apt('clean')
    shutil.rmtree(WORK, ignore_errors=True)
    os.sync()
    log('RESULT: ' + result)
    log(state)
    count_ended(state == 'DONE')
    with open(LOG, errors='replace') as whole:
        lines = [line for line in whole if not line.startswith('(Reading database')]
    title = 'AEROS_LINUX_INSTALL %s %s\n' % (state, ' '.join(sys.argv[1:]))
    wrong = [line for line in lines if line.startswith(('E:', 'W:', 'dpkg:', ' '))][:20]
    remember([] if state == 'DONE' else [title, *wrong, *lines[-14:]])
    tell_console([title, *lines[-14:]])


main()
