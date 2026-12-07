//! Writes a disk image (.img, .iso) from Files onto a USB drive, the way
//! Rufus or Etcher do: opening the image shows a card naming the drive that
//! will be erased, and only its Erase button writes, a slice per desktop
//! frame. Swapping the drive in between, or while writing, stops it.

use super::*;
use crate::block::Disk;

const CHUNK: usize = 256 * 1024;

struct Job {
    descriptor: u32,
    total: u64,
    done: u64,
    shown_percent: u64,
    /// The drive's size when the user said yes: a different drive stops it.
    sectors: u64,
}

/// What the confirmation card asks about.
#[derive(Clone, Copy)]
pub(super) struct UsbConfirm {
    path: shell::Text<256>,
    name: shell::Text<64>,
    drive: shell::Text<64>,
    sectors: u64,
    bytes: u64,
}

static JOB: crate::sync::TicketLock<Option<Job>> = crate::sync::TicketLock::new(None);
static BUFFER: crate::sync::TicketLock<[u8; CHUNK]> = crate::sync::TicketLock::new([0; CHUNK]);

pub(super) fn is_image(name: &str) -> bool {
    let lower = |suffix: &str| {
        name.len() > suffix.len()
            && name.as_bytes()[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
    };
    lower(".img") || lower(".iso") || lower(".raw")
}

fn drive_size(bytes: u64, out: &mut ClockBuffer56) {
    if bytes < 1_000_000_000 {
        let _ = write!(out, "{} MB", bytes / 1_000_000);
    } else {
        let tenths = bytes / 100_000_000;
        let _ = write!(out, "{}.{} GB", tenths / 10, tenths % 10);
    }
}

/// Unmounts every volume on the USB drive; false if one is the home folder
/// or has files open.
fn release_usb() -> bool {
    let device = crate::datafs::device_name(Disk::Usb);
    for index in 0..16 {
        let Some(info) = crate::datafs::mount_info(index) else {
            continue;
        };
        if info.device != device {
            continue;
        }
        let path = core::str::from_utf8(&info.path[..info.path_len]).unwrap_or("");
        let Some(name) = path.strip_prefix("/media/") else {
            return false;
        };
        if crate::datafs::eject(name).is_err() {
            return false;
        }
    }
    true
}

pub(super) fn writing() -> bool {
    JOB.lock().is_some()
}

/// The USB drive as the user knows it: its volume name and size.
fn drive_description(sectors: u64, out: &mut shell::Text<64>) {
    let device = crate::datafs::device_name(Disk::Usb);
    let label = (0..16).find_map(|index| {
        let info = crate::datafs::mount_info(index)?;
        (info.device == device).then_some(info)
    });
    let mut size = ClockBuffer56::new();
    drive_size(sectors * 512, &mut size);
    match label {
        Some(info) => {
            let path = core::str::from_utf8(&info.path[..info.path_len]).unwrap_or("");
            let name = path.strip_prefix("/media/").unwrap_or("USB drive");
            let _ = write!(out, "\"{name}\" ({})", size.as_str());
        }
        None => {
            let _ = write!(out, "The {} USB drive", size.as_str());
        }
    }
}

pub(super) fn draw_confirm(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    confirm: &UsbConfirm,
    focus: u8,
) {
    let mut first: shell::Text<96> = shell::Text::new();
    let _ = write!(first, "{} will be erased", confirm.drive.as_str());
    let mut second: shell::Text<96> = shell::Text::new();
    let _ = write!(second, "and {} written onto it.", confirm.name.as_str());
    let mut size = ClockBuffer56::new();
    drive_size(confirm.bytes, &mut size);
    let mut third: shell::Text<96> = shell::Text::new();
    let _ = write!(
        third,
        "Everything on it now is lost. Image: {}",
        size.as_str()
    );
    super::flow::draw_card(
        painter,
        layout,
        font,
        "Erase the USB drive?",
        &[first.as_str(), second.as_str(), third.as_str()],
        "Erase",
        focus,
    );
}

impl DesktopState {
    /// Called when Files opens `name`; true when it was a disk image and this
    /// took care of it.
    pub(super) fn files_offer_usb_write(&mut self, name: &str) -> bool {
        if !is_image(name) {
            return false;
        }
        if writing() {
            self.files_set_status("An image is already being written to the USB drive.");
            return true;
        }
        let sectors = Disk::Usb.sectors();
        if sectors == 0 {
            self.files_set_status("Plug in a USB drive to write this image to it.");
            return true;
        }
        if crate::blockdev::boot_disk() == Some(Disk::Usb) {
            self.files_set_status("AerOS is running from this USB drive, so it can't be written.");
            return true;
        }
        let path = self.files_child_path(name);
        if path.as_str().starts_with("/media/") {
            self.files_set_status("Copy the image off the USB drive first.");
            return true;
        }
        let Ok(metadata) = vfs::metadata(path.as_str()) else {
            self.files_set_status("Could not read this image.");
            return true;
        };
        let capacity = sectors * 512;
        if metadata.size == 0 || metadata.size > capacity {
            self.files_set_status("This image is bigger than the USB drive.");
            return true;
        }
        let mut confirm = UsbConfirm {
            path,
            name: shell::Text::new(),
            drive: shell::Text::new(),
            sectors,
            bytes: metadata.size,
        };
        let _ = confirm.name.push_str_checked(&name[..name.len().min(60)]);
        drive_description(sectors, &mut confirm.drive);
        self.usb_confirm = Some(confirm);
        self.usb_confirm_focus = 0;
        true
    }

    pub(super) fn usb_confirm_key(&mut self, key: DesktopKey) -> DesktopAction {
        match key {
            DesktopKey::Escape => self.usb_confirm = None,
            DesktopKey::Left | DesktopKey::Right | DesktopKey::Tab => self.usb_confirm_focus ^= 1,
            DesktopKey::Activate => {
                if self.usb_confirm_focus == 1 {
                    self.usb_start_write();
                } else {
                    self.usb_confirm = None;
                }
            }
            _ => return DesktopAction::Idle,
        }
        DesktopAction::Redraw
    }

    pub(super) fn usb_confirm_click(&mut self, point: Point) -> DesktopAction {
        if super::flow::RESET_OK.contains(point) {
            self.usb_start_write();
        } else if super::flow::RESET_CANCEL.contains(point)
            || !super::flow::reset_card().contains(point)
        {
            self.usb_confirm = None;
        }
        DesktopAction::Redraw
    }

    /// The user pressed Erase: the drive must still be the one shown.
    fn usb_start_write(&mut self) {
        let Some(confirm) = self.usb_confirm.take() else {
            return;
        };
        let path = confirm.path;
        let Ok(metadata) = vfs::metadata(path.as_str()) else {
            self.files_set_status("Could not read this image.");
            return;
        };
        if Disk::Usb.sectors() != confirm.sectors || writing() {
            self.files_set_status("The USB drive changed. Open the image again to choose.");
            return;
        }
        if !release_usb() {
            self.files_set_status("Close the files open on the USB drive first.");
            return;
        }
        let Ok(descriptor) = vfs::open_file(path.as_str(), false, false, false, 0, false) else {
            self.files_set_status("Could not read this image.");
            return;
        };
        *JOB.lock() = Some(Job {
            descriptor,
            total: metadata.size,
            done: 0,
            shown_percent: u64::MAX,
            sectors: confirm.sectors,
        });
        crate::serial::format(format_args!(
            "AEROS_USB_WRITE start bytes={}\n",
            metadata.size
        ));
        crate::notify::push(
            1,
            "Writing to the USB drive",
            "Don't unplug it until AerOS says it's done.",
        );
        self.files_set_status("Writing to the USB drive: 0%");
    }

    /// One slice of a running write; true when the progress shown changed.
    pub(super) fn usb_write_tick(&mut self) -> bool {
        let mut job = JOB.lock();
        let Some(current) = job.as_mut() else {
            return false;
        };
        let mut buffer = BUFFER.lock();
        let offset = current.done;
        let same_drive = Disk::Usb.sectors() == current.sectors;
        let wanted = ((current.total - offset) as usize).min(CHUNK);
        let read = vfs::read_at(current.descriptor, offset as usize, &mut buffer[..wanted]);
        let ok = same_drive
            && match read {
                Ok(length) if length > 0 => {
                    let sectors = length.div_ceil(512);
                    buffer[length..sectors * 512].fill(0);
                    let written = crate::block::write(
                        Disk::Usb,
                        offset / 512,
                        sectors,
                        &buffer[..sectors * 512],
                    );
                    if written {
                        current.done += length as u64;
                    }
                    written
                }
                _ => false,
            };
        let finished = ok && current.done >= current.total;
        if !ok || finished {
            let descriptor = current.descriptor;
            let done = current.done;
            *job = None;
            drop(buffer);
            drop(job);
            let _ = vfs::close(descriptor);
            crate::block::invalidate_disk(Disk::Usb);
            crate::serial::format(format_args!(
                "AEROS_USB_WRITE done ok={} bytes={}\n",
                finished, done
            ));
            if finished {
                crate::notify::push(
                    1,
                    "USB drive ready",
                    "The image is written. You can unplug the drive.",
                );
                self.files_set_status("Done. You can unplug the USB drive.");
            } else {
                crate::notify::push(
                    0,
                    "Writing to the USB drive failed",
                    "Unplug it and try again.",
                );
                self.files_set_status("Writing to the USB drive failed.");
            }
            return true;
        }
        let percent = current.done * 100 / current.total;
        if percent == current.shown_percent {
            return false;
        }
        current.shown_percent = percent;
        drop(buffer);
        drop(job);
        let mut message = ClockBuffer56::new();
        let _ = write!(message, "Writing to the USB drive: {percent}%");
        self.files_set_status(message.as_str());
        self.app == DesktopApp::Files
    }
}
