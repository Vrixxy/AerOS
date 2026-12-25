# Parts of AerOS made by others

AerOS's own code is under the AerOS Non-Commercial License (`LICENSE`). The
parts below were made by others and keep their own licenses. Full license
texts are in the `LICENSES` folder of an installed AerOS and in the
components' own files.

## Built into the AerOS kernel

| Part | License |
|---|---|
| AMD display driver (`amdgpu`), DRM and TTM, through FreeBSD's `drm-kmod` | MIT. One header, `amdgpu_vkms.h`, is marked GPL-2.0-or-later |
| `linuxkpi` pieces from `drm-kmod` | BSD-2-Clause, MIT |
| `search-ui`: the look of the browser, translated from Search by Office Commun (Swift) to Rust | MIT, copyright 2026 Office Commun; text in `search-ui/LICENSE` |
| Wi-Fi and Bluetooth: written for AerOS after Linux's `mt76` and `btusb` drivers (register names, firmware protocol) | `mt76` is ISC |
| Plus Jakarta Sans | SIL Open Font License 1.1, copyright 2020 The Plus Jakarta Sans Project Authors |
| Roboto Mono | SIL Open Font License 1.1, copyright 2015 The Roboto Mono Project Authors |
| Spelling word list from SCOWL | see `assets/dict/LICENSE-SCOWL.txt` |

## Programs AerOS carries

Separate programs, unchanged from Debian 13 unless noted. AerOS starts them;
it isn't linked with them.

| Part | License |
|---|---|
| BusyBox | GPL-2.0 |
| bash, coreutils, grep, sed, gzip, tar, findutils, diffutils, make, patch, nano | GPL-3.0-or-later |
| git, hostname, kill (procps) | GPL-2.0 |
| less, mawk, xz, bzip2, vim | their own free licenses |
| glibc, gcc's libraries | LGPL-2.1-or-later; GPL-3.0 with the GCC runtime exception |
| Perl | Artistic License or GPL |
| Python | PSF License |
| ncurses terminal descriptions | MIT-style |

## The Linux part

| Part | License |
|---|---|
| Linux 6.12.107 from Debian (`VMLINUZ`, modules in `INITRD` and `ROOTFS`) | GPL-2.0 |
| `virtio_snd`, rebuilt with one fix from newer Linux (`tools/build-virtio-snd.sh`) | GPL-2.0 |
| Debian 13 packages in `ROOTFS`: `LICENSES/DEBIAN-PACKAGES.txt` lists each with its version | each its own |
| Firefox ESR, as Debian builds it | MPL-2.0. Firefox is a trademark of the Mozilla Foundation |
| WebKitGTK 2.54, the engine of AerOS's browser, as Debian builds it | LGPL-2.1, BSD, MIT |
| WPE WebKit 2.48.3 and Cog, only in Linux images up to AerOS 0.2.0; built with `tools/build-webkit.sh` and the changes in `tools/webkit-patches` | LGPL-2.1, BSD, MIT |
| EasyList and EasyPrivacy, the ad lists of AerOS's browser, turned into WebKit rules by `tools/web-filters.py` (https://easylist.to) | CC BY-SA 3.0 (their other choice is GPL-3.0); the text is in the image beside the rules |

## Starting the PC

| Part | License |
|---|---|
| shim 15.8 and MokManager, Ubuntu's copies signed by Microsoft | BSD-2-Clause |
| GRUB 2.14-2ubuntu1, Ubuntu's copy with two bytes changed so the left and right arrow keys choose (`tools/patch-grub-arrows.py`), signed with AerOS's key | GPL-3.0-or-later |

Ubuntu, Debian, Microsoft and Mozilla did not make, check or approve AerOS.

## Firmware

| Part | License |
|---|---|
| AMD graphics (`FIRMWARE.PAK`) | `LICENSE.amdgpu`: redistribution allowed, unchanged |
| MediaTek MT7961 Wi-Fi and Bluetooth (`MT7961*.BIN`), from linux-firmware | `LICENCE.mediatek`: redistribution allowed, unchanged |

## Aero (added by the user, not in the download)

| Part | License |
|---|---|
| Gemma 4 E4B, Google | Apache-2.0 |
| Kitten TTS voice | Apache-2.0 |
| Whisper, OpenAI | MIT |

## Getting the source code

The source of every Debian package is at
<https://snapshot.debian.org> under the version in
`LICENSES/DEBIAN-PACKAGES.txt`; GRUB's and shim's are at
<https://launchpad.net/ubuntu/+source/grub2> and
<https://launchpad.net/ubuntu/+source/shim>. The changes AerOS made are in its
own repository, in the files named above.

For any part under the GPL or LGPL you can also get the source from the AerOS
author, for three years after you received it, for no more than the cost of
sending it: AerOS.contact@protonmail.com.
