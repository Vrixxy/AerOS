//! Who holds `/dev/dri` handles. The module's bridge table (`BRIDGE_FILES` in
//! kernel/linux/lib/drm_bridge.c) is shared by every program, so one program
//! may hold only `PER_PROGRAM` of it.

#![cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]

use crate::sync::TicketLock;

const HANDLES: usize = 64;
const PER_PROGRAM: usize = 8;
const EMFILE: i32 = 24;

/// The program that opened each bridge handle.
static OWNERS: TicketLock<[Option<u64>; HANDLES]> = TicketLock::new([None; HANDLES]);

/// Opens through `open` for `program` unless it already holds its share. A
/// handle outside the table is closed again, since it can't be counted.
fn claim(
    owners: &mut [Option<u64>; HANDLES],
    program: u64,
    open: impl FnOnce() -> i32,
    close: impl FnOnce(i32),
) -> i32 {
    let held = owners
        .iter()
        .filter(|owner| **owner == Some(program))
        .count();
    if held >= PER_PROGRAM {
        return -EMFILE;
    }
    let handle = open();
    if handle < 0 {
        return handle;
    }
    match usize::try_from(handle)
        .ok()
        .and_then(|index| owners.get_mut(index))
    {
        Some(owner) => {
            *owner = Some(program);
            handle
        }
        None => {
            close(handle);
            -EMFILE
        }
    }
}

/// Opens DRM minor `minor` for `program`: a handle, or a negative errno.
#[cfg(feature = "linux-drivers")]
pub(super) fn open(minor: u32, program: u64) -> i32 {
    claim(
        &mut OWNERS.lock(),
        program,
        || crate::linux::drm_open(minor),
        crate::linux::drm_close,
    )
}

/// Closes a handle. Its place is freed first, so a handle the module hands
/// out again is never cleared under its new owner.
#[cfg(feature = "linux-drivers")]
pub(super) fn close(handle: i32) {
    {
        let mut owners = OWNERS.lock();
        if let Some(owner) = usize::try_from(handle)
            .ok()
            .and_then(|index| owners.get_mut(index))
        {
            *owner = None;
        }
    }
    crate::linux::drm_close(handle);
}

/// One program gets only its share, another can still open, a closed
/// handle frees its place, and a handle outside the table is refused and
/// closed. Returns (handles the first program got, verified).
#[cfg(feature = "boot-test")]
pub(super) fn share_self_test() -> (usize, bool) {
    let mut owners = [None; HANDLES];
    let mut handles = 0i32..;
    let mut closed = 0;
    let mut first = 0;
    while claim(
        &mut owners,
        7,
        || handles.next().unwrap_or(-1),
        |_| closed += 1,
    ) >= 0
    {
        first += 1;
        if first > HANDLES {
            return (first, false);
        }
    }
    let other = claim(
        &mut owners,
        9,
        || handles.next().unwrap_or(-1),
        |_| closed += 1,
    ) >= 0;
    if let Some(owner) = owners.get_mut(0) {
        *owner = None;
    }
    let again = claim(&mut owners, 7, || 0, |_| closed += 1) == 0;
    let outside = HANDLES as i32;
    let refused = claim(&mut owners, 11, || outside, |_| closed += 1) == -EMFILE;
    let verified = first == PER_PROGRAM && other && again && refused && closed == 1;
    (first, verified)
}
