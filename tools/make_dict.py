"""Builds assets/dict/words.bin from SCOWL word lists (Debian wamerican and
wbritish, /usr/share/dict/*-english).

Format: lowercase words sorted, front-coded in blocks of 32. Each word is a
byte 0x80 | how many leading bytes it shares with the previous word (0 at a
block start), then its remaining letters, then 0x0a.
"""
import sys

BLOCK = 32
words = set()
for path in sys.argv[1:-1]:
    for line in open(path, encoding="utf-8", errors="ignore"):
        word = line.strip()
        if word.endswith("'s"):
            continue
        word = word.lower()
        if word and all("a" <= c <= "z" or c == "'" for c in word) and len(word) <= 31:
            words.add(word)
out = bytearray()
previous = ""
for index, word in enumerate(sorted(words)):
    shared = 0
    if index % BLOCK:
        while shared < min(len(word), len(previous)) and word[shared] == previous[shared]:
            shared += 1
    out.append(0x80 | shared)
    out += word[shared:].encode()
    out.append(10)
    previous = word
open(sys.argv[-1], "wb").write(out)
print(len(words), "words,", len(out), "bytes")
