#!/usr/bin/env python3
"""Which Linux kernel functions do .ko drivers need, and which of them AerOS has.

    python3 ko-report.py MODULE_DIR [--exports kernel/src/kmod_exports.txt] [--top N]

Reads every .ko / .ko.xz / .ko.zst under MODULE_DIR, lists each module's
undefined symbols, and prints: how many modules AerOS could link today, the
symbols that unlock the most modules, and the modules closest to loading.
"""
import argparse
import collections
import lzma
import os
import struct
import sys


def elf_undefined(data):
    if data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
        return None
    e_type, e_machine = struct.unpack_from("<HH", data, 16)
    if e_type != 1 or e_machine != 62:
        return None
    shoff = struct.unpack_from("<Q", data, 40)[0]
    shentsize, shnum = struct.unpack_from("<HH", data, 58)
    sections = []
    for i in range(shnum):
        sh = struct.unpack_from("<IIQQQQIIQQ", data, shoff + i * shentsize)
        sections.append(sh)
    undefined = set()
    provided = set()
    for sh in sections:
        if sh[1] != 2:  # SHT_SYMTAB
            continue
        strtab = sections[sh[6]]
        str_off = strtab[4]
        for j in range(sh[5] // 24):
            name_off, info, _other, shndx, _value, _size = struct.unpack_from(
                "<IBBHQQ", data, sh[4] + j * 24)
            if name_off == 0:
                continue
            end = data.index(b"\0", str_off + name_off)
            name = data[str_off + name_off:end].decode()
            if shndx == 0:
                undefined.add(name)
            elif name.startswith("__ksymtab_"):
                provided.add(name[len("__ksymtab_"):])
    return undefined, provided


def load(path):
    with open(path, "rb") as handle:
        data = handle.read()
    if path.endswith(".xz"):
        data = lzma.decompress(data)
    elif path.endswith(".zst"):
        return None
    return data


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("directory")
    parser.add_argument("--exports")
    parser.add_argument("--top", type=int, default=40)
    args = parser.parse_args()
    exports = set()
    if args.exports:
        with open(args.exports) as handle:
            exports = {line.split()[0] for line in handle if line.strip() and not line.startswith("#")}
    modules = {}
    provided_by_modules = set()
    for root, _dirs, files in os.walk(args.directory):
        for name in files:
            if ".ko" not in name:
                continue
            path = os.path.join(root, name)
            data = load(path)
            parsed = elf_undefined(data) if data else None
            if parsed is not None:
                modules[os.path.relpath(path, args.directory)] = parsed[0]
                provided_by_modules.update(parsed[1])
    frequency = collections.Counter()
    for needed in modules.values():
        frequency.update(needed)
    ready = [m for m, n in modules.items() if n <= exports]
    print(f"modules: {len(modules)}  distinct kernel symbols needed: {len(frequency)}")
    print(f"AerOS exports: {len(exports)}  modules that link today: {len(ready)}")
    print(f"\nTop {args.top} missing symbols (modules needing each):")
    for symbol, count in frequency.most_common():
        if symbol in exports:
            continue
        print(f"  {count:5d}  {symbol}")
        args.top -= 1
        if args.top == 0:
            break
    core = collections.Counter()
    for needed in modules.values():
        core.update(needed - provided_by_modules)
    print(f"\nSymbols other modules export (loadable as dependencies): {len(provided_by_modules)}")
    print(f"Kernel-core symbols needed: {len(core)}")
    print("If AerOS provided the N most-used kernel-core symbols (other modules loaded as dependencies):")
    ranked = [symbol for symbol, _ in core.most_common()]
    for n in (100, 250, 500, 1000, 2000, 4000, len(ranked)):
        have = set(ranked[:n]) | exports | provided_by_modules
        linked = sum(1 for needed in modules.values() if needed <= have)
        print(f"  N={n:5d}: {linked:4d} of {len(modules)} modules link")
    closest = sorted(modules.items(), key=lambda item: len(item[1] - exports))[:25]
    print("\nClosest modules (missing count):")
    for name, needed in closest:
        missing = sorted(needed - exports)
        print(f"  {len(missing):4d}  {name}  {' '.join(missing[:8])}")


if __name__ == "__main__":
    sys.exit(main())
