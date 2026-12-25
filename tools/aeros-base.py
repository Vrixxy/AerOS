#!/usr/bin/python3
"""Brings the list of installed packages and the system's accounts up to date
after AerOS's Linux image changed. Apps the user installs lie in a layer over the image, with a copy of
that list from when the image was older. Each package is listed as the files
one really sees are: the image's, unless the layer has its own.
Installed as /usr/local/sbin/aeros-base.

  aeros-base accounts FOLDER       the accounts; FOLDER has the image's passwd and group
  aeros-base packages STATUS LAYER the packages; LAYER is the upper folder of /var/lib

init runs the first. The second is not part of the start: in the guest apt's
check took minutes there.
"""
import os
import re
import subprocess
import sys

STATUS = '/var/lib/dpkg/status'
INFO = '/dpkg/info/'


def entries(path):
    """{(package, architecture): its paragraph}, in the file's order."""
    found = {}
    with open(path, encoding='utf-8', errors='surrogateescape') as file:
        for text in re.split(r'\n\n+', file.read()):
            name = re.search(r'^Package: (\S+)$', text, re.M)
            kind = re.search(r'^Architecture: (\S+)$', text, re.M)
            if name:
                found[name[1], kind[1] if kind else ''] = text.strip('\n')
    return found


def has_files(folder, key):
    return any(os.path.exists(folder + INFO + name + '.list') for name in (key[0], '%s:%s' % key))


def merged(image, own, layer, whole):
    """The true list. `layer` holds what the user's installs changed, `whole`
    is that over the image."""
    result = {}
    for key, text in own.items():
        if has_files(layer, key):
            result[key] = text  # installed or renewed by the user
        elif key in image:
            result[key] = image[key]
        elif has_files(whole, key) or not re.search(r'^Status: .* installed$', text, re.M):
            result[key] = text
        # else: it was the older image's and went with it
    for key, text in image.items():
        # What the user removed stays removed: the layer still knows its name.
        if key not in own:
            result[key] = text
    return result


def lines(path):
    with open(path, encoding='utf-8', errors='surrogateescape') as file:
        return [line.split(':') for line in file.read().splitlines() if line.count(':') >= 3]


def renew(path, rows):
    """Writes the file anew beside it, then puts it in its place."""
    with open(path + '.new', 'w', encoding='utf-8', errors='surrogateescape') as file:
        os.fchmod(file.fileno(), 0o644)
        file.write(''.join(':'.join(row) + '\n' for row in rows))
        file.flush()
        os.fsync(file.fileno())
    os.replace(path + '.new', path)


def with_missing(image, own):
    """`own` and the image's system accounts it lacks, each under its own
    number or, where the user's apps took that, under a free one."""
    rows, names, taken = list(own), {row[0] for row in own}, {row[2] for row in own}
    for row in image:
        if row[0] in names or not row[2].isdigit() or int(row[2]) >= 1000:
            continue
        number = row[2]
        if number in taken:
            number = next((str(n) for n in range(100, 1000) if str(n) not in taken), None)
            if number is None:
                continue
        rows.append(row[:2] + [number] + row[3:])
        names.add(row[0])
        taken.add(number)
    return rows


def accounts(image, etc):
    """Adds what the image's programs run as to an older copy of the lists."""
    old, own = lines(image + '/group'), lines(etc + '/group')
    groups = with_missing(old, own)
    number = {row[0]: row[2] for row in groups}
    name = {row[2]: row[0] for row in old}
    users = lines(etc + '/passwd')
    whole = with_missing(lines(image + '/passwd'), users)
    for row in whole[len(users):]:
        row[3] = number.get(name.get(row[3]), row[3])
    added = len(groups) - len(own) + len(whole) - len(users)
    if added:
        renew(etc + '/group', groups)
        renew(etc + '/passwd', whole)
    return added


def adds_up(listed):
    """Whether apt finds the needs of every package in a list met."""
    try:
        return subprocess.run(['apt-get', '-o', 'Dir::State::status=' + listed, 'check'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def main():
    if sys.argv[1] == 'accounts':
        print('AEROS_LINUX_ACCOUNTS added=%d' % accounts(sys.argv[2], '/etc'))
        return
    image_path, layer = sys.argv[2:4]
    if not os.path.exists(layer + '/dpkg/status'):
        return  # nothing was installed yet: one sees the image's own list
    image, own = entries(image_path), entries(STATUS)
    if len(image) < 50 or len(own) < 50:
        sys.exit('that is not a list of packages')
    result = merged(image, own, layer, '/var/lib')
    kept = False
    changed = sum(own.get(key) != text for key, text in result.items()) + len(own.keys() - result.keys())
    if changed:
        with open(STATUS + '.new', 'w', encoding='utf-8', errors='surrogateescape') as file:
            file.write(''.join(text + '\n\n' for text in result.values()))
            file.flush()
            os.fsync(file.fileno())
        # A list with gaps would stop apt from installing anything: then the
        # older one stays, with which it works.
        kept = adds_up(STATUS) and not adds_up(STATUS + '.new')
        if kept:
            os.remove(STATUS + '.new')
        else:
            os.replace(STATUS, STATUS + '-before')
            os.replace(STATUS + '.new', STATUS)
        # Made from what was there before, too.
        for command in (['ldconfig'], ['glib-compile-schemas', '/usr/share/glib-2.0/schemas']):
            try:
                subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=20)
            except (OSError, subprocess.TimeoutExpired):
                pass
    print('AEROS_LINUX_PACKAGES listed=%d changed=%d kept_old=%s' % (len(result), changed, str(kept).lower()))


if __name__ == '__main__':
    main()
