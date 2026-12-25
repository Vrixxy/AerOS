"""Writes src/data.rs from the Swift sources: python -I tools/gen_data.py <Sources/Search>"""
import json, pathlib, re, sys

src = pathlib.Path(sys.argv[1])
out = pathlib.Path(__file__).resolve().parent.parent / "src" / "data.rs"
texts = {p.name: p.read_text(encoding="utf-8") for p in src.glob("*.swift")}
every = "\n".join(texts.values())
index = "\n".join(l for l in texts["SettingsIndex.swift"].split("\n") if not l.strip().startswith("//"))
settings = "\n".join(l for l in texts["Settings.swift"].split("\n") if not l.strip().startswith("//"))
STR = r'"((?:[^"\\]|\\.)*)"'

def rust(s):
    return json.dumps(s, ensure_ascii=False)

def unswift(s):
    s = re.sub(r"\\u\{([0-9a-fA-F]+)\}", lambda m: chr(int(m[1], 16)), s)
    return s.replace('\\"', '"').replace("\\n", "\n")

def static(name):
    """A key written as Type.name, such as YouTubePiPSkip.key."""
    kind, _, field = name.partition(".")
    at = re.search(rf"\b(?:enum|struct|class|extension) {kind}\b", every)
    if not at:
        return None
    m = re.compile(rf"static let {field}(?:: String)? = {STR}").search(every, at.start())
    return m[1] if m else None

def block(text, start):
    depth, i, quoted = 0, start, False
    while i < len(text):
        c = text[i]
        if quoted:
            if c == "\\": i += 1
            elif c == '"': quoted = False
        elif c == '"': quoted = True
        elif c in "({[": depth += 1
        elif c in ")}]":
            depth -= 1
            if depth == 0:
                return text[start:i + 1]
        i += 1
    return text[start:]

def titles(kind):
    at = re.search(rf"\benum {kind}\b[^{{]*", every)
    if not at:
        return []
    body = block(every, at.end())
    t = re.search(r"var title: String \{", body)
    if t:
        inner = block(body, t.end() - 1)
        found = re.findall(rf"case [^:]+:\s*(?:return )?{STR}", inner)
        if found:
            return [unswift(f) for f in found if "\\(" not in f]
        if "rawValue" in inner:
            return [unswift(f) for f in re.findall(rf"case \w+ = {STR}", body)]
    raw = re.findall(rf"case \w+ = {STR}", body)
    return [unswift(f) for f in raw]

controls = {}
for m in re.finditer(r"private func \w+Control\(_ id: String\) -> some View \{", settings):
    body = block(settings, m.end() - 1)
    parts = re.split(r"\n        case ", body)
    for part in parts[1:]:
        head, _, rest = part.partition(":")
        ids = [unswift(i) for i in re.findall(STR, head)]
        ids += [s for s in (static(n) for n in re.findall(r"\b([A-Z]\w+\.\w+)", head)) if s]
        kind = re.search(r"(\w+)\.allCases", rest)
        given = re.findall(rf"Text\({STR}\)\.tag", rest) + re.findall(rf'\? {STR} : "[^"]*"\)\.tag', rest)
        choices = titles(kind[1]) if kind else []
        if "Pictures(" in rest:
            c = ("Pictures", choices or [unswift(x) for x in re.findall(rf"\(\w+, {STR}, AnyView", rest)])
        elif "Segmented(" in rest and choices:
            c = ("Segments", choices)
        elif "Picker(" in rest:
            c = ("Menu", [unswift(g) for g in given] + choices)
        elif "Ticks(" in rest:
            c = ("Ticks", [unswift(x) for x in re.findall(rf"\({STR}, Binding", rest)])
        elif "Slider(" in rest: c = ("Slider", [])
        elif "Steps(" in rest: c = ("Steps", [])
        elif re.search(r"\bSwitch\(on", rest) or "ScreenshotsSwitch" in rest: c = ("Switch", [])
        elif re.search(r"Pill\(", rest):
            p = [unswift(x) for x in re.findall(rf"Pill\([^\"\n]*{STR}", rest) if "\\(" not in x]
            c = ("Buttons", p[:1])
        elif "Always(" in rest: c = ("Always", [])
        else:
            c = ("Custom", [])
        for i in ids:
            controls.setdefault(i, c)

defaults = {k: v == "true" for k, v in re.findall(r'forKey: "([\w.]+)"\) as\? Bool \?\? (true|false)', every)}

groups = re.findall(rf"\.init\(id: {STR}, page: \.(\w+), title: {STR}, icon: {STR}\)", index)
items, at = [], index.index("static let items")
for m in re.finditer(r"\.init\(id: ", index[at:]):
    b = block(index, at + m.start() + 5)
    def get(k):
        f = re.search(rf"\b{k}: {STR}", b)
        return unswift(f[1]) if f and "\\(" not in f[1] else None
    ident = get("id")
    if ident is None:
        n = re.search(r"id: ([A-Z]\w+\.\w+)", b)
        ident = static(n[1]) if n else None
    if ident is None or get("title") is None or get("group") is None:
        print("skipped", b[:90].replace("\n", " "), file=sys.stderr)
        continue
    keys = re.search(r"\bkeys: \[(.*?)\]", b, re.S)
    keys = re.findall(STR, keys[1]) if keys else []
    words = re.search(r"\bwords: \[(.*?)\]", b, re.S)
    kind = re.search(r"\bkind: \.(\w+)", b)
    items.append(dict(id=ident, group=get("group"), icon=get("icon") or "", title=get("title"),
        detail=get("detail") or "", more=get("more"), parent=get("parent"), within=get("within"),
        words=" ".join(re.findall(STR, words[1])) if words else "",
        kind=kind[1] if kind else "control", advanced="advanced: true" in b, find="findOnly: true" in b,
        on=any(defaults.get(k, False) for k in keys)))

shortcuts = texts["Shortcuts.swift"]
commands = []
for m in re.finditer(r"\n        Command\(", shortcuts):
    b = block(shortcuts, m.end() - 1)
    h = re.match(rf"\((?:{STR}|(\w+\.\w+)), (?:{STR}|(\w+\.\w+)), \.(\w+),\s*(nil|KeyCombo\((?:[^()\"]|{STR})*\))", b)
    if not h:
        print("skipped command", b[:80].replace("\n", " "), file=sys.stderr)
        continue
    ident = h[1] or static(h[2]) or (re.search(rf"static let {h[2].split('.')[1]} = {STR}", shortcuts) or [None, None])[1]
    title = h[3] or static(h[4])
    if not ident or not title or "\\(" in ident:
        print("skipped command", b[:80].replace("\n", " "), file=sys.stderr)
        continue
    combo = ""
    if h[6] != "nil":
        k = unswift(re.search(STR, h[6])[1])
        cmd = "command: false" not in h[6]
        combo = "".join(s for on, s in ((f"control: true" in h[6], "⌃"), ("option: true" in h[6], "⌥"),
            ("shift: true" in h[6], "⇧"), (cmd, "⌘")) if on)
        combo += {"left": "←", "right": "→", "up": "↑", "down": "↓", "tab": "⇥", "delete": "⌫"}.get(k, k.upper())
    commands.append((ident, unswift(title), h[5], combo))
for n in range(1, 10):
    commands.append((f"spaces.{n}", f"Space {n}", "spaces", f"⌃{n}"))

# Rows whose control the switch above builds out of other views.
controls.update({
    "look": ("Pictures", ["Auto", "Light", "Dark"]),
    "arc.setup": ("Buttons", ["Set Up"]),
    "clear.history": ("Buttons", ["Export…", "Clear…"]),
    "privacy.httpsFirst": ("Ticks", ["Wi-Fi sign-in", "HTTPS first"]),
    "links.little": ("Menu", ["Small window", "Browser tab"]),
    "translate.target": ("Menu", ["System language"]),
    "updates.version": ("Buttons", ["Check now"]),
    "tabs.sleep": ("Segments", ["Never", "Later", "Normal", "Sooner"]),
    "links.peek": ("Menu", ["Off", "Shift-click", "Option-Shift-click", "Option-Command-click", "Middle-click"]),
    "bookmarks.fromMenu": ("Ticks", ["Bookmark", "Go to selected address", "Open in another browser"]),
})

def opt(s):
    return "None" if s is None else f"Some({rust(s)})"

w = ["// Generated by tools/gen_data.py from Search (MIT, Copyright (c) 2026 Office Commun). Do not edit.",
     "use crate::settings::{Choice, Command, Group, Item, Kind, Page};", "",
     f"pub static GROUPS: [Group; {len(groups)}] = ["]
for g, page, title, icon in groups:
    w.append(f"    Group {{ id: {rust(g)}, page: Page::{page.capitalize()}, title: {rust(title)}, icon: {rust(icon)} }},")
w += ["];", "", f"pub static ITEMS: [Item; {len(items)}] = ["]
missing = []
for i in items:
    kind, list_ = controls.get(i["id"], ("Custom", []))
    if i["kind"] == "note": kind, list_ = "Always", []
    if kind == "Custom": missing.append(i["id"])
    choice = {"Switch": "Choice::Switch", "Always": "Choice::Always", "Slider": "Choice::Slider",
              "Steps": "Choice::Steps", "Custom": "Choice::Custom"}.get(kind)
    if choice is None:
        choice = f"Choice::{kind}(&[{', '.join(rust(x) for x in list_)}])"
    w.append(f"    Item {{ id: {rust(i['id'])}, group: {rust(i['group'])}, icon: {rust(i['icon'])}, title: {rust(i['title'])}, "
             f"detail: {rust(i['detail'])}, more: {opt(i['more'])}, words: {rust(i['words'])}, kind: Kind::{i['kind'].capitalize()}, "
             f"parent: {opt(i['parent'])}, within: {opt(i['within'])}, advanced: {str(i['advanced']).lower()}, "
             f"find_only: {str(i['find']).lower()}, on: {str(i['on']).lower()}, choice: {choice} }},")
w += ["];", "", f"pub static COMMANDS: [Command; {len(commands)}] = ["]
for c in commands:
    w.append(f"    Command {{ id: {rust(c[0])}, title: {rust(c[1])}, section: {rust(c[2])}, keys: {rust(c[3])} }},")
w += ["];", ""]
out.write_text("\n".join(w), encoding="utf-8", newline="\n")
print(len(groups), "groups", len(items), "items", len(commands), "commands; no control:", missing)
from collections import Counter
print(Counter(controls.get(i["id"], ("Custom",))[0] for i in items))
for i in items:
    k, l = controls.get(i["id"], ("Custom", []))
    if k in ("Menu", "Segments", "Pictures", "Ticks", "Buttons"): print(i["id"], k, l)
