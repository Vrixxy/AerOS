#!/bin/sh
# Builds assets/kmod/hello.ko (run in WSL Debian): Debian 6.12's x86-64
# module code-generation flags on a tiny stand-in driver.
set -e
here=$(dirname "$0")
gcc -c -O2 -std=gnu11 -mcmodel=kernel -fno-pic -mno-red-zone -mno-sse -mno-mmx \
  -mfentry -pg -mrecord-mcount -mfunction-return=thunk-extern -mindirect-branch=thunk-extern \
  -fstack-protector-strong -mstack-protector-guard-reg=gs -mstack-protector-guard-offset=40 \
  -fno-asynchronous-unwind-tables -ffreestanding -fno-builtin \
  "$here/hello.c" -o "$here/../../assets/kmod/hello.ko"
