#!/usr/bin/env python3
"""Puts a kernel into the first (FAT) partition of a raw disk image with mtools
in WSL: put-boot-file.py <image> <kernel.efi>."""
import subprocess
import sys


def linux(path):
    path = path.replace("\\", "/")
    return f"/mnt/{path[0].lower()}{path[2:]}"


image, kernel = (linux(path) for path in sys.argv[1:3])
sys.exit(subprocess.run(
    ["wsl.exe", "-d", "Debian", "--", "mcopy", "-o", "-i", f"{image}@@1048576",
     kernel, "::/EFI/BOOT/BOOTX64.EFI"]).returncode)
