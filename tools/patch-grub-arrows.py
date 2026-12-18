"""Makes Right act as Down and Left as Up in GRUB's keyboard table.

Usage: patch-grub-arrows.py <grubx64.efi> <output>   (the result must be signed again)
"""
import struct, sys

UP, DOWN, RIGHT, LEFT = 0x800048, 0x800050, 0x80004D, 0x80004B
data = open(sys.argv[1], "rb").read()
# GRUB's own codes for the firmware's scan codes 0 to 4, in order.
table = struct.pack("<5I", 0, UP, DOWN, RIGHT, LEFT)
if data.count(table) != 1:
    sys.exit(f"the key table was found {data.count(table)} times, not once")
open(sys.argv[2], "wb").write(data.replace(table, struct.pack("<5I", 0, UP, DOWN, DOWN, UP)))
