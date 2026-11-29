//! Persistent system settings (time zone, automatic time, keyboard layout,
//! sound, brightness and the quick-settings switches). Saved to
//! `/data/SETTINGS.DAT` on the boot volume so they survive restarts.

// The Settings app (UI pending) drives the setters.
#![allow(dead_code)]

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::vfs;

const PATH: &str = "/data/SETTINGS.DAT";
const MAGIC: &[u8; 4] = b"AES1";

static NTP_ENABLED: AtomicBool = AtomicBool::new(true);

pub fn ntp_enabled() -> bool {
    NTP_ENABLED.load(Ordering::Acquire)
}

pub fn set_ntp_enabled(enabled: bool) {
    NTP_ENABLED.store(enabled, Ordering::Release);
    save();
}

pub fn set_keyboard_layout(index: usize) {
    crate::keymap::set_layout(index);
    save();
}

pub fn set_timezone(index: usize) {
    crate::rtc::set_timezone_index(index);
    save();
}

/// What the desktop keeps across restarts besides the above: sound, screen
/// brightness and the quick-settings switches.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Prefs {
    pub volume: u8,
    pub muted: bool,
    pub brightness: u8,
    pub wifi: bool,
    pub bluetooth: bool,
    pub airplane: bool,
    pub battery_saver: bool,
    pub adblock_off: bool,
    pub live_wallpaper: bool,
}

impl Prefs {
    const PRESENT: u64 = 1 << 63;

    fn pack(self) -> u64 {
        let switches = u64::from(self.muted)
            | u64::from(self.wifi) << 1
            | u64::from(self.bluetooth) << 2
            | u64::from(self.airplane) << 3
            | u64::from(self.battery_saver) << 4
            | u64::from(self.adblock_off) << 5
            | u64::from(self.live_wallpaper) << 6;
        Self::PRESENT | u64::from(self.volume) | u64::from(self.brightness) << 8 | switches << 16
    }

    fn unpack(packed: u64) -> Option<Self> {
        let switch = |bit: u32| packed >> (16 + bit) & 1 != 0;
        (packed & Self::PRESENT != 0).then(|| Self {
            volume: (packed as u8).min(100),
            brightness: ((packed >> 8) as u8).clamp(8, 100),
            muted: switch(0),
            wifi: switch(1),
            bluetooth: switch(2),
            airplane: switch(3),
            battery_saver: switch(4),
            adblock_off: switch(5),
            live_wallpaper: switch(6),
        })
    }
}

static PREFS: AtomicU64 = AtomicU64::new(0);

/// The desktop preferences a saved file held, if it held any.
pub fn prefs() -> Option<Prefs> {
    Prefs::unpack(PREFS.load(Ordering::Acquire))
}

pub fn set_prefs(prefs: Prefs) -> bool {
    PREFS.store(prefs.pack(), Ordering::Release);
    save()
}

/// The file: magic, time zone, automatic time, keyboard layout, a spare
/// byte, then (since the desktop preferences were added) those, packed.
const BASE_BYTES: usize = 8;
const FULL_BYTES: usize = 16;
/// Then the glass material (Settings > Display), 16 bytes.
const GLASS_BYTES: usize = 32;

fn pack_glass(glass: crate::aerui::GlassOptics) -> [u8; 16] {
    let [angle_low, angle_high] = glass.light_angle.to_le_bytes();
    let [ior_low, ior_high] = glass.refraction.to_le_bytes();
    [
        b'H',
        glass.depth,
        ior_low,
        ior_high,
        glass.splay,
        glass.dispersion,
        glass.frost,
        angle_low,
        angle_high,
        glass.light,
        glass.tint.red,
        glass.tint.green,
        glass.tint.blue,
        glass.tint.alpha,
        glass.adaptive as u8,
        0,
    ]
}

fn unpack_glass(bytes: &[u8]) -> Option<crate::aerui::GlassOptics> {
    // 'G' was the thick glass: keep only its colour and contrast choice.
    if bytes.len() >= 16 && bytes[0] == b'G' {
        return Some(crate::aerui::GlassOptics {
            tint: crate::aerui::Rgba::new(bytes[10], bytes[11], bytes[12], bytes[13]),
            adaptive: bytes[14] != 0,
            ..crate::aerui::GlassOptics::DEFAULT
        });
    }
    (bytes.len() >= 16 && bytes[0] == b'H').then(|| crate::aerui::GlassOptics {
        depth: bytes[1].min(40),
        refraction: u16::from_le_bytes([bytes[2], bytes[3]]).clamp(100, 300),
        splay: bytes[4].clamp(1, 60),
        dispersion: bytes[5].min(80),
        frost: bytes[6].min(200),
        light_angle: u16::from_le_bytes([bytes[7], bytes[8]]) % 360,
        light: bytes[9].min(100),
        tint: crate::aerui::Rgba::new(bytes[10], bytes[11], bytes[12], bytes[13]),
        adaptive: bytes[14] != 0,
    })
}

/// Reads the saved settings (if any) and applies them.
pub fn load() -> bool {
    let Ok(descriptor) = vfs::open_file(PATH, false, false, false, 0, false) else {
        return false;
    };
    let mut bytes = [0u8; GLASS_BYTES + 1];
    let read = vfs::read(descriptor, &mut bytes);
    let _ = vfs::close(descriptor);
    let Ok(length) = read else {
        return false;
    };
    if (length != BASE_BYTES && length != FULL_BYTES && length != GLASS_BYTES) || &bytes[..4] != MAGIC {
        return false;
    }
    crate::rtc::set_timezone_index(bytes[4] as usize);
    NTP_ENABLED.store(bytes[5] != 0, Ordering::Release);
    crate::keymap::set_layout(bytes[6] as usize);
    if length == GLASS_BYTES
        && let Some(glass) = unpack_glass(&bytes[FULL_BYTES..GLASS_BYTES])
    {
        crate::aerui::set_glass_optics(glass);
    }
    if length >= FULL_BYTES {
        let mut packed = [0u8; 8];
        packed.copy_from_slice(&bytes[BASE_BYTES..FULL_BYTES]);
        PREFS.store(u64::from_le_bytes(packed), Ordering::Release);
    }
    true
}

pub fn save() -> bool {
    let mut bytes = [0u8; GLASS_BYTES];
    bytes[..4].copy_from_slice(MAGIC);
    bytes[4] = crate::rtc::timezone_index() as u8;
    bytes[5] = ntp_enabled() as u8;
    bytes[6] = crate::keymap::layout_index() as u8;
    let packed = PREFS.load(Ordering::Acquire);
    bytes[BASE_BYTES..FULL_BYTES].copy_from_slice(&packed.to_le_bytes());
    let glass = crate::aerui::glass_optics();
    bytes[FULL_BYTES..].copy_from_slice(&pack_glass(glass));
    // Without desktop preferences or a changed glass the file stays short.
    let length = if glass != crate::aerui::GlassOptics::DEFAULT {
        GLASS_BYTES
    } else if packed == 0 {
        BASE_BYTES
    } else {
        FULL_BYTES
    };
    let Ok(descriptor) = vfs::open_file(PATH, true, false, true, 0o644, true) else {
        return false;
    };
    let written = vfs::write(descriptor, &bytes[..length], false) == Ok(length);
    let _ = vfs::close(descriptor);
    written
}

/// Apps hidden from the launcher and Spotlight, by name hash.
const HIDDEN_PATH: &str = "/data/HIDDEN.DAT";
const HIDDEN_MAX: usize = 32;
static HIDDEN: crate::sync::TicketLock<(bool, [u64; HIDDEN_MAX])> =
    crate::sync::TicketLock::new((false, [0; HIDDEN_MAX]));

fn app_key(name: &str) -> u64 {
    name.bytes()
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ byte.to_ascii_lowercase() as u64).wrapping_mul(0x100_0000_01b3)
        })
        .max(1)
}

const LOCKED_PATH: &str = "/data/LOCKED.DAT";
const LOCKED_MAX: usize = 16;
static LOCKED: crate::sync::TicketLock<(bool, [u64; LOCKED_MAX])> =
    crate::sync::TicketLock::new((false, [0; LOCKED_MAX]));

fn locked_list() -> crate::sync::TicketGuard<'static, (bool, [u64; LOCKED_MAX])> {
    let mut list = LOCKED.lock();
    if !list.0 {
        list.0 = true;
        if let Ok(descriptor) = vfs::open_file(LOCKED_PATH, false, false, false, 0, false) {
            let mut bytes = [0u8; LOCKED_MAX * 8];
            let read = vfs::read(descriptor, &mut bytes).unwrap_or(0);
            let _ = vfs::close(descriptor);
            for (slot, chunk) in bytes[..read - read % 8].chunks_exact(8).enumerate() {
                list.1[slot] = u64::from_le_bytes(chunk.try_into().unwrap_or([0; 8]));
            }
        }
    }
    list
}

/// The password-locked folder `path` is in (itself or a parent): the length
/// of that folder's path within `path`.
pub fn locked_folder(path: &str) -> Option<usize> {
    let list = locked_list();
    if list.1.iter().all(|&key| key == 0) {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    trimmed
        .match_indices('/')
        .map(|(at, _)| at)
        .filter(|&at| at > 0)
        .chain(core::iter::once(trimmed.len()))
        .find(|&end| end > 0 && list.1.contains(&app_key(&trimmed[..end])))
}

/// Locks a folder behind the account password, or removes the lock.
pub fn set_folder_locked(path: &str, locked: bool) -> bool {
    let key = app_key(path.trim_end_matches('/'));
    let mut list = locked_list();
    let entries = &mut list.1;
    if locked {
        if !entries.contains(&key) {
            let Some(free) = entries.iter_mut().find(|slot| **slot == 0) else {
                return false;
            };
            *free = key;
        }
    } else {
        for slot in entries.iter_mut().filter(|slot| **slot == key) {
            *slot = 0;
        }
    }
    let mut bytes = [0u8; LOCKED_MAX * 8];
    let mut length = 0;
    for &key in entries.iter().filter(|&&key| key != 0) {
        bytes[length..length + 8].copy_from_slice(&key.to_le_bytes());
        length += 8;
    }
    let Ok(descriptor) = vfs::open_file(LOCKED_PATH, true, false, true, 0o644, true) else {
        return false;
    };
    let written = vfs::write(descriptor, &bytes[..length], false) == Ok(length);
    let _ = vfs::close(descriptor);
    written
}

fn hidden_list() -> crate::sync::TicketGuard<'static, (bool, [u64; HIDDEN_MAX])> {
    let mut list = HIDDEN.lock();
    if !list.0 {
        list.0 = true;
        if let Ok(descriptor) = vfs::open_file(HIDDEN_PATH, false, false, false, 0, false) {
            let mut bytes = [0u8; HIDDEN_MAX * 8];
            let read = vfs::read(descriptor, &mut bytes).unwrap_or(0);
            let _ = vfs::close(descriptor);
            for (slot, chunk) in bytes[..read - read % 8].chunks_exact(8).enumerate() {
                list.1[slot] = u64::from_le_bytes(chunk.try_into().unwrap_or([0; 8]));
            }
        }
    }
    list
}

pub fn app_hidden(name: &str) -> bool {
    let key = app_key(name);
    hidden_list().1.contains(&key)
}

pub fn hidden_app_count() -> usize {
    hidden_list().1.iter().filter(|&&key| key != 0).count()
}

/// Hides or shows an app; false when the list is full or could not be saved.
pub fn set_app_hidden(name: &str, hidden: bool) -> bool {
    let key = app_key(name);
    let mut list = hidden_list();
    let entries = &mut list.1;
    if hidden {
        if !entries.contains(&key) {
            let Some(free) = entries.iter_mut().find(|slot| **slot == 0) else {
                return false;
            };
            *free = key;
        }
    } else {
        for slot in entries.iter_mut().filter(|slot| **slot == key) {
            *slot = 0;
        }
    }
    let mut bytes = [0u8; HIDDEN_MAX * 8];
    let mut length = 0;
    for &key in entries.iter().filter(|&&key| key != 0) {
        bytes[length..length + 8].copy_from_slice(&key.to_le_bytes());
        length += 8;
    }
    let Ok(descriptor) = vfs::open_file(HIDDEN_PATH, true, false, true, 0o644, true) else {
        return false;
    };
    let written = vfs::write(descriptor, &bytes[..length], false) == Ok(length);
    let _ = vfs::close(descriptor);
    written
}

#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    let sample = Prefs {
        volume: 37,
        muted: true,
        brightness: 64,
        wifi: false,
        bluetooth: true,
        airplane: false,
        battery_saver: true,
        adblock_off: false,
        live_wallpaper: true,
    };
    let round_trip = Prefs::unpack(sample.pack()) == Some(sample);
    let absent = Prefs::unpack(0).is_none();
    // Out-of-range values in a damaged file come back inside their ranges.
    let clamped = Prefs::unpack(Prefs::PRESENT | 0xffff)
        .is_some_and(|prefs| prefs.volume == 100 && prefs.brightness == 100)
        && Prefs::unpack(Prefs::PRESENT).is_some_and(|prefs| prefs.brightness == 8);
    let glass = crate::aerui::GlassOptics {
        depth: 12,
        refraction: 175,
        splay: 20,
        dispersion: 40,
        frost: 120,
        light_angle: 300,
        light: 55,
        tint: crate::aerui::Rgba::new(1, 2, 3, 64),
        adaptive: false,
    };
    let glass_round_trip = unpack_glass(&pack_glass(glass)) == Some(glass);
    round_trip && absent && clamped && glass_round_trip
}
