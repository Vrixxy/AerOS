#!/usr/bin/python3
"""Turns ad lists in Adblock Plus form (EasyList, EasyPrivacy) into the rules
of WebKit's content filter, for AerOS's browser (tools/aeros-web.c).

  web-filters.py OUT.json LIST.txt...

What the filter has no words for (scripts, regular expressions, headers) is
left out; the number of those is printed.
"""
import collections
import json
import re
import sys

TYPES = {'script': 'script', 'image': 'image', 'stylesheet': 'style-sheet', 'font': 'font', 'media': 'media',
         'xmlhttprequest': 'fetch', 'websocket': 'websocket', 'ping': 'ping', 'other': 'other', 'popup': 'popup'}
# Everything a page loads, but never the page itself.
PARTS = ['image', 'style-sheet', 'script', 'font', 'media', 'raw', 'svg-document', 'ping', 'fetch', 'websocket', 'other']
HOST = r'^[a-z]+://([^/:]+\.)?'
MOST_RULES = 140000  # the engine takes 150000
AT_ONCE = 80  # selectors in one rule


def pattern(text):
    """The address part of a rule as the engine's kind of expression."""
    start = ''
    if text.startswith('||'):
        start, text = HOST, text[2:]
    elif text.startswith('|'):
        start, text = '^', text[1:]
    else:
        text = text.lstrip('*')
    last = ''
    if text.endswith('|'):
        text, last = text[:-1], '$'
    elif text.endswith('^') and '/' not in text and start == HOST:
        text, last = text[:-1], '[/:]'
    text = text.rstrip('*') if not last else text
    made = ''
    for letter in text:
        if letter == '*':
            made += '.*'
        elif letter == '^':
            made += '[/:&?=]'
        elif letter in '.+?$()[]{}\\|':
            made += '\\' + letter
        else:
            made += letter
    return start + made + last


def domains(names):
    """(with, without) from a.com|~b.com; None when there is nothing usable."""
    good, bad = [], []
    for name in names:
        side, name = (bad, name[1:]) if name.startswith('~') else (good, name)
        name = name.strip().lower()
        if name and re.fullmatch(r'[a-z0-9.-]+', name):
            side.append('*' + name)
        elif side is good:
            good.append(None)
    wanted = [name for name in good if name]
    if good and not wanted:
        return None
    return wanted, bad


def limit(trigger, wanted, unwanted):
    if wanted:
        trigger['if-domain'] = sorted(set(wanted))
    elif unwanted:
        trigger['unless-domain'] = sorted(set(unwanted))
    return trigger


def network(line):
    """The kind ('block', 'allow' or 'page') and trigger of an address rule."""
    kind = 'block'
    if line.startswith('@@'):
        kind, line = 'allow', line[2:]
    if line.startswith('/') and re.search(r'/(\$[^/]*)?$', line) and len(line) > 2:
        return None  # a regular expression
    address, _, options = line.rpartition('$') if '$' in line else (line, '', '')
    kinds, without, trigger, only = [], [], {}, ([], [])
    for option in filter(None, options.split(',')):
        name, _, value = option.partition('=')
        name = name.lower()
        if name in ('third-party', '3p'):
            trigger['load-type'] = ['third-party']
        elif name in ('~third-party', '1p', 'first-party'):
            trigger['load-type'] = ['first-party']
        elif name == 'domain':
            only = domains(value.split('|'))
            if only is None:
                return None
        elif name == 'match-case':
            trigger['url-filter-is-case-sensitive'] = True
        elif name in ('subdocument', '~subdocument'):
            (without if name[0] == '~' else kinds).append('document')
        elif name in TYPES:
            kinds.append(TYPES[name])
        elif name[:1] == '~' and name[1:] in TYPES:
            without.append(TYPES[name[1:]])
        elif kind == 'allow' and name in ('document', 'elemhide', 'generichide', 'doc', 'ehide', 'ghide'):
            kind = 'page'
        else:
            return None
    text = pattern(address)
    if not text.isascii() or len(re.sub(r'\W', '', text.replace(HOST, ''))) < 3 and not only[0]:
        return None  # it would fit nearly everything
    trigger['url-filter'] = text or '.*'
    if kinds == ['document']:
        trigger['load-context'] = ['child-frame']
    if kinds:
        if 'fetch' in kinds:
            kinds.append('raw')
        if 'document' in kinds and len(kinds) > 1 and trigger.get('load-type') != ['third-party']:
            kinds.remove('document')
        trigger['resource-type'] = sorted(set(kinds))
    elif without or trigger.get('load-type') != ['third-party']:
        trigger['resource-type'] = [part for part in PARTS if part not in without]
    limit(trigger, *only)
    if kind == 'page':
        host = re.fullmatch(re.escape(HOST) + r'([a-z0-9\\.-]+)\[/:\]', text)
        if not host:
            return None
        return kind, {'url-filter': '.*', 'if-domain': ['*' + host[1].replace('\\', '')]}
    return kind, trigger


NOT_CSS = re.compile(r':(has-text|contains|matches|upward|xpath|style|remove|nth-ancestor|watch|min-text|others|if|-abp|'
                     r'media|shadow)|^\+js|^\^|^script:|[{}]|/\*')


def main():
    out, lists = sys.argv[1], sys.argv[2:]
    lines = dict.fromkeys(line.strip() for name in lists for line in open(name, encoding='utf-8', errors='replace'))
    everywhere, on_some, spared = [], collections.defaultdict(list), collections.defaultdict(list)
    blocks, allows, pages, skipped = [], [], [], 0
    for line in lines:
        if not line or line[0] in '![' or line.startswith('# '):
            continue
        hidden = re.match(r'^([^#$]*)#(@?)#(.+)$', line)
        if hidden:
            names, but, selector = hidden[1], hidden[2], hidden[3].strip()
            limits = domains(names.split(',')) if names else ([], [])
            if limits is None or NOT_CSS.search(selector) or not selector.isascii():
                skipped += 1
            elif but:
                spared[selector] += limits[0]
            elif limits[0]:
                on_some[tuple(sorted(limits[0]))].append(selector)
            else:
                everywhere.append((selector, limits[1]))
            continue
        if re.search(r'#[@?$%]*#|#\?#|#\$#', line):
            skipped += 1
            continue
        rule = network(line)
        if not rule:
            skipped += 1
            continue
        {'block': blocks, 'allow': allows, 'page': pages}[rule[0]].append(rule[1])

    def hide(trigger, selectors):
        return [{'trigger': {'url-filter': '.*', **trigger},
                 'action': {'type': 'css-display-none', 'selector': ','.join(selectors[at:at + AT_ONCE])}}
                for at in range(0, len(selectors), AT_ONCE)]

    plain = [selector for selector, unless in everywhere if not unless and selector not in spared]
    rules = hide({}, plain)
    for selector, unless in everywhere:
        if unless or selector in spared:
            names = sorted(set(unless + spared.get(selector, [])))
            rules += hide({'unless-domain': names} if names else {}, [selector])
    for names, selectors in on_some.items():
        rules += hide({'if-domain': list(names)}, selectors)
    ignore = {'type': 'ignore-previous-rules'}
    rules += [{'trigger': trigger, 'action': {'type': 'block'}} for trigger in blocks]
    # The last word is with the exceptions.
    rules = rules[:MOST_RULES - len(allows) - len(pages)]
    rules += [{'trigger': trigger, 'action': ignore} for trigger in allows + pages]
    with open(out, 'w') as file:
        json.dump(rules, file, separators=(',', ':'))
    print('%d rules (%d addresses, %d exceptions, %d hidden parts), %d left out'
          % (len(rules), len(blocks), len(allows) + len(pages), len(plain) + len(on_some), skipped))


if __name__ == '__main__':
    main()
