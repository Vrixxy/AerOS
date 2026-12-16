#!/bin/sh
# Builds the kbuild self-test modules in WSL Debian; copies aeros_core.ko to
# assets/kmod and writes kernel/src/kmod_layout.rs.
set -e
src=$(cd "$(dirname "$0")" && pwd)
work=$HOME/aeros-kbuild
rm -rf "$work" && mkdir -p "$work" && cp "$src"/Makefile "$src"/*.c "$work"/
make -s -C /lib/modules/6.12.107+deb13-amd64/build M="$work" modules
strip --strip-debug -o "$src/../../../assets/kmod/aeros_core.ko" "$work/aeros_core.ko"
strip --strip-debug -o "$src/../../../assets/kmod/aeros_pci.ko" "$work/aeros_pci.ko"
python3 "$src/gen-layout.py" "$work/aeros_offsets.ko" > "$src/../../../kernel/src/kmod_layout.rs"
