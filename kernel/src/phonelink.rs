//! iPhone clipboard over Wi-Fi: a small HTTP service on port 8642 that an
//! iOS Shortcut talks to. `POST /clip` puts the request body on AerOS's
//! clipboard and `GET /clip` returns what is on it. Every request carries
//! the pairing code from Settings > Account (`?code=` or an `X-Code`
//! header). `POST /file` (AirDrop-style sharing) streams the body into
//! /home/Pictures (pictures) or /home/Downloads, named by an `X-Name` header.
//! Off until turned on there, and nothing is served while AerOS is locked.

use crate::sync::TicketLock;
use crate::tcpnet;
use crate::vfs;

pub const PORT: u16 = 8642;
const PATH: &str = "/data/PHONE.DAT";
const MAGIC: &[u8; 4] = b"APL1";
const REQUEST_MAX: usize = 20 * 1024;
const SLOTS: usize = 2;
const TIMEOUT_NS: u64 = 8_000_000_000;
const MAX_FAILURES: u32 = 5;
const BLOCK_NS: u64 = 60_000_000_000;
const FILE_MAX: usize = 512 << 20;
/// Per desktop frame, so a big file doesn't stall the screen.
const UPLOAD_BUDGET_NS: u64 = 6_000_000;

#[derive(Clone, Copy)]
struct Upload {
    descriptor: u32,
    remaining: usize,
    size: usize,
    path: crate::shell::Text<128>,
}

#[derive(Clone, Copy)]
struct Pending {
    socket: usize,
    len: usize,
    started: u64,
    upload: Option<Upload>,
}

struct Link {
    loaded: bool,
    enabled: bool,
    code: [u8; 6],
    listener: Option<usize>,
    pending: [Option<Pending>; SLOTS],
    failures: u32,
    blocked_until: u64,
    status: &'static str,
}

static LINK: TicketLock<Link> = TicketLock::new(Link {
    loaded: false,
    enabled: false,
    code: [b'0'; 6],
    listener: None,
    pending: [None; SLOTS],
    failures: 0,
    blocked_until: 0,
    status: "",
});
static BUFFERS: TicketLock<[[u8; REQUEST_MAX]; SLOTS]> = TicketLock::new([[0; REQUEST_MAX]; SLOTS]);

fn new_code() -> [u8; 6] {
    let mut random = [0u8; 8];
    if !crate::random::fill(&mut random) {
        random = crate::random::next_u64().to_le_bytes();
    }
    let mut value = u64::from_le_bytes(random) % 1_000_000;
    let mut code = [b'0'; 6];
    for digit in code.iter_mut().rev() {
        *digit = b'0' + (value % 10) as u8;
        value /= 10;
    }
    code
}

fn load(link: &mut Link) {
    if link.loaded {
        return;
    }
    link.loaded = true;
    let mut bytes = [0u8; 11];
    let read = vfs::open_file(PATH, false, false, false, 0, false).ok().map(|descriptor| {
        let read = vfs::read(descriptor, &mut bytes).unwrap_or(0);
        let _ = vfs::close(descriptor);
        read
    });
    if read == Some(11) && &bytes[..4] == MAGIC && bytes[5..].iter().all(u8::is_ascii_digit) {
        link.enabled = bytes[4] != 0;
        link.code.copy_from_slice(&bytes[5..]);
    } else {
        link.code = new_code();
    }
}

fn save(link: &Link) -> bool {
    let mut bytes = [0u8; 11];
    bytes[..4].copy_from_slice(MAGIC);
    bytes[4] = u8::from(link.enabled);
    bytes[5..].copy_from_slice(&link.code);
    match vfs::open_file(PATH, true, false, true, 0o600, true) {
        Ok(descriptor) => {
            let written = vfs::write(descriptor, &bytes, false).is_ok();
            let _ = vfs::close(descriptor);
            written
        }
        Err(_) => false,
    }
}

pub fn enabled() -> bool {
    let mut link = LINK.lock();
    load(&mut link);
    link.enabled
}

pub fn set_enabled(on: bool) -> bool {
    let mut link = LINK.lock();
    load(&mut link);
    link.enabled = on;
    link.failures = 0;
    link.status = if on { "Waiting" } else { "" };
    if !on {
        close_all(&mut link);
    }
    save(&link)
}

/// A fresh pairing code; the old one stops working.
pub fn renew_code() -> bool {
    let mut link = LINK.lock();
    load(&mut link);
    link.code = new_code();
    save(&link)
}

pub fn code() -> [u8; 6] {
    let mut link = LINK.lock();
    load(&mut link);
    link.code
}

pub fn status() -> &'static str {
    LINK.lock().status
}

fn close_all(link: &mut Link) {
    let listener = link.listener.take();
    let pending = core::mem::replace(&mut link.pending, [None; SLOTS]);
    tcpnet::with_tcp(|tcp, sink, now| {
        if let Some(index) = listener {
            tcp.close(index, now, sink);
        }
        for request in pending.iter().flatten() {
            tcp.abort(request.socket, now, sink);
        }
    });
}

/// From the desktop loop: accepts and answers requests.
pub fn tick(signed_in: bool) {
    let Some(mut link) = LINK.try_lock() else {
        return;
    };
    load(&mut link);
    if !link.enabled || !crate::net::is_ready() {
        if link.listener.is_some() {
            close_all(&mut link);
        }
        return;
    }
    if link.listener.is_none() {
        link.listener = tcpnet::with_tcp(|tcp, sink, now| {
            let index = tcp.socket()?;
            if tcp.bind(index, PORT).is_err() || tcp.listen(index).is_err() {
                tcp.close(index, now, sink);
                return None;
            }
            Some(index)
        });
        tcpnet::activate();
        let Some(_) = link.listener else {
            link.status = "Port busy";
            return;
        };
        link.status = "Waiting";
    }
    tcpnet::poll();
    let Some(listener) = link.listener else {
        return;
    };
    let now = crate::time::monotonic_nanoseconds();
    for slot in 0..SLOTS {
        if link.pending[slot].is_none()
            && let Some(socket) = tcpnet::with_tcp(|tcp, _, _| tcp.accept(listener))
        {
            link.pending[slot] = Some(Pending { socket, len: 0, started: now, upload: None });
        }
    }
    let mut buffers = BUFFERS.lock();
    for slot in 0..SLOTS {
        let Some(mut request) = link.pending[slot].take() else {
            continue;
        };
        let buffer = &mut buffers[slot];
        if let Some(upload) = request.upload.as_mut() {
            let finished = receive_file(&mut link, request.socket, upload, buffer, &mut request.started);
            if finished {
                tcpnet::with_tcp(|tcp, sink, now| tcp.close(request.socket, now, sink));
            } else {
                link.pending[slot] = Some(request);
            }
            continue;
        }
        let (read, hung_up) = tcpnet::with_tcp(|tcp, sink, _| {
            let read = tcp.read(request.socket, &mut buffer[request.len..], sink);
            (read, tcp.hung_up(request.socket))
        });
        if let Ok(count) = read {
            request.len += count;
        }
        if let Some(head) = buffer[..request.len].windows(4).position(|window| window == b"\r\n\r\n")
            && buffer[..head].starts_with(b"POST /file")
        {
            match start_file(&mut link, request.socket, &buffer[..request.len], head, signed_in, now) {
                Some(mut upload) => {
                    request.started = now;
                    let finished = receive_file(&mut link, request.socket, &mut upload, buffer, &mut request.started);
                    if finished {
                        tcpnet::with_tcp(|tcp, sink, now| tcp.close(request.socket, now, sink));
                    } else {
                        request.upload = Some(upload);
                        link.pending[slot] = Some(request);
                    }
                }
                None => tcpnet::with_tcp(|tcp, sink, now| tcp.close(request.socket, now, sink)),
            }
            continue;
        }
        let finished = match framing(&buffer[..request.len]) {
            Some((head, body)) => {
                answer(&mut link, request.socket, &buffer[..request.len], head, body, signed_in, now);
                true
            }
            None if request.len == REQUEST_MAX => {
                reply(request.socket, 413, "Too long", b"That's more than AerOS takes at once.");
                true
            }
            None => hung_up || read.is_err_and(|error| error != crate::tcp::EAGAIN) || now > request.started + TIMEOUT_NS,
        };
        if finished {
            tcpnet::with_tcp(|tcp, sink, now| tcp.close(request.socket, now, sink));
        } else {
            link.pending[slot] = Some(request);
        }
    }
}

/// (end of the header block, body length) once the whole request is in.
fn framing(data: &[u8]) -> Option<(usize, usize)> {
    let head = data.windows(4).position(|window| window == b"\r\n\r\n")?;
    let length = header(&data[..head], b"content-length")
        .and_then(|value| core::str::from_utf8(value).ok())
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    (data.len() >= head + 4 + length).then_some((head, length))
}

fn header<'a>(head: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    head.split(|&byte| byte == b'\n').skip(1).find_map(|line| {
        let colon = line.iter().position(|&byte| byte == b':')?;
        line[..colon].eq_ignore_ascii_case(name).then(|| line[colon + 1..].trim_ascii())
    })
}

fn answer(link: &mut Link, socket: usize, data: &[u8], head: usize, body: usize, signed_in: bool, now: u64) {
    let line_end = data[..head].iter().position(|&byte| byte == b'\r').unwrap_or(head);
    let mut parts = data[..line_end].split(|&byte| byte == b' ');
    let method = parts.next().unwrap_or(b"");
    let target = parts.next().unwrap_or(b"");
    let (path, query) = match target.iter().position(|&byte| byte == b'?') {
        Some(at) => (&target[..at], &target[at + 1..]),
        None => (target, &b""[..]),
    };
    if path != b"/clip" {
        reply(socket, 404, "Not found", b"AerOS answers at /clip and /file.");
        return;
    }
    if !allowed(link, socket, &data[..head], query, signed_in, now) {
        return;
    }
    match method {
        b"POST" | b"PUT" => {
            let text = &data[head + 4..head + 4 + body];
            let text = match core::str::from_utf8(text) {
                Ok(text) => text.trim_end_matches(['\r', '\n']),
                Err(_) => {
                    reply(socket, 415, "Not text", b"Send the clipboard as text.");
                    return;
                }
            };
            if text.is_empty() {
                reply(socket, 400, "Empty", b"The clipboard was empty.");
                return;
            }
            crate::clipboard::get().push(text.as_bytes());
            link.status = "Got text";
            let mut preview: crate::shell::Text<64> = crate::shell::Text::new();
            for ch in text.chars().take(48) {
                let mut utf8 = [0u8; 4];
                let piece: &str = if ch.is_control() { " " } else { ch.encode_utf8(&mut utf8) };
                let _ = preview.push_str_checked(piece);
            }
            crate::notify::push(1, "Copied from your phone", preview.as_str());
            reply(socket, 200, "OK", b"Copied to AerOS.");
        }
        b"GET" => {
            let text = crate::clipboard::scratch();
            let length = crate::clipboard::get().current().map_or(0, |current| {
                text[..current.len()].copy_from_slice(current);
                current.len()
            });
            link.status = "Sent clipboard";
            reply(socket, 200, "OK", &text[..length]);
        }
        _ => reply(socket, 405, "Use GET or POST", b"Use GET or POST."),
    }
}

/// The code and lock checks every request goes through; false once refused.
fn allowed(link: &mut Link, socket: usize, head: &[u8], query: &[u8], signed_in: bool, now: u64) -> bool {
    if now < link.blocked_until {
        reply(socket, 429, "Too many tries", b"Wrong code too many times. Wait a minute.");
        return false;
    }
    let given = header(head, b"x-code").or_else(|| {
        query.split(|&byte| byte == b'&').find_map(|pair| pair.strip_prefix(b"code="))
    });
    if !given.is_some_and(|given| crate::auth::constant_time_eq(given, &link.code)) {
        link.failures += 1;
        if link.failures >= MAX_FAILURES {
            link.failures = 0;
            link.blocked_until = now + BLOCK_NS;
        }
        link.status = "Wrong code tried";
        crate::audit::record("PHONE", format_args!("wrong code"));
        reply(socket, 403, "Wrong code", b"Check the code in AerOS Settings > Account.");
        return false;
    }
    link.failures = 0;
    if !signed_in {
        reply(socket, 423, "Locked", b"Unlock AerOS first.");
        return false;
    }
    true
}

fn is_picture(name: &str) -> bool {
    let lower = |suffix: &str| {
        name.len() > suffix.len() && name.as_bytes()[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
    };
    [".jpg", ".jpeg", ".png", ".heic", ".heif", ".gif", ".bmp", ".webp"].iter().any(|suffix| lower(suffix))
}

/// The extension a nameless file most likely has, from its first bytes.
fn guess_extension(start: &[u8]) -> &'static str {
    if start.starts_with(&[0xff, 0xd8, 0xff]) {
        ".jpg"
    } else if start.starts_with(b"\x89PNG") {
        ".png"
    } else if start.starts_with(b"%PDF") {
        ".pdf"
    } else if start.len() >= 12 && &start[4..8] == b"ftyp" {
        match &start[8..12] {
            b"heic" | b"heix" | b"mif1" => ".heic",
            b"qt  " => ".mov",
            _ => ".mp4",
        }
    } else {
        ""
    }
}

/// Opens the file a `POST /file` goes into; None once it has answered.
fn start_file(link: &mut Link, socket: usize, data: &[u8], head: usize, signed_in: bool, now: u64) -> Option<Upload> {
    let line_end = data[..head].iter().position(|&byte| byte == b'\r').unwrap_or(head);
    let target = data[..line_end].split(|&byte| byte == b' ').nth(1).unwrap_or(b"");
    let query = target.iter().position(|&byte| byte == b'?').map_or(&b""[..], |at| &target[at + 1..]);
    if !allowed(link, socket, &data[..head], query, signed_in, now) {
        return None;
    }
    let Some(size) = header(&data[..head], b"content-length")
        .and_then(|value| core::str::from_utf8(value).ok())
        .and_then(|value| value.trim().parse::<usize>().ok())
    else {
        reply(socket, 411, "Length needed", b"Send the file with a Content-Length.");
        return None;
    };
    if size == 0 || size > FILE_MAX {
        reply(socket, 413, "Too big", b"AerOS takes files up to 512 MB.");
        return None;
    }
    let mut name: crate::shell::Text<80> = crate::shell::Text::new();
    if let Some(given) = header(&data[..head], b"x-name") {
        for &byte in given.iter().take(64) {
            let keep = byte.is_ascii_alphanumeric() || b" -_.()".contains(&byte);
            let _ = name.push_str_checked(if keep { core::str::from_utf8(core::slice::from_ref(&byte)).unwrap_or("_") } else { "_" });
        }
    }
    let trimmed = name.as_str().trim_matches(|ch: char| ch == '.' || ch == ' ');
    let mut base: crate::shell::Text<80> = crate::shell::Text::new();
    let _ = base.push_str_checked(if trimmed.is_empty() { "From iPhone" } else { trimmed });
    if !base.as_str().contains('.') {
        let _ = base.push_str_checked(guess_extension(&data[head + 4..]));
    }
    let folder = if is_picture(base.as_str()) { "/home/Pictures" } else { "/home/Downloads" };
    let _ = vfs::create_directory(folder, 0o755);
    let (stem, extension) = match base.as_str().rfind('.') {
        Some(at) if at > 0 => (&base.as_str()[..at], &base.as_str()[at..]),
        _ => (base.as_str(), ""),
    };
    for attempt in 1..100 {
        let mut path: crate::shell::Text<128> = crate::shell::Text::new();
        let _ = core::fmt::Write::write_fmt(&mut path, format_args!("{folder}/{stem}"));
        if attempt > 1 {
            let _ = core::fmt::Write::write_fmt(&mut path, format_args!(" ({attempt})"));
        }
        let _ = path.push_str_checked(extension);
        if vfs::metadata(path.as_str()).is_ok() {
            continue;
        }
        let Ok(descriptor) = vfs::open_file(path.as_str(), true, true, true, 0o644, true) else {
            break;
        };
        link.status = "Receiving a file";
        let mut upload = Upload { descriptor, remaining: size, size, path };
        let early = &data[head + 4..];
        let early = &early[..early.len().min(size)];
        if !early.is_empty() && !matches!(vfs::write(descriptor, early, true), Ok(n) if n == early.len()) {
            fail_file(&upload, socket);
            return None;
        }
        upload.remaining -= early.len();
        return Some(upload);
    }
    reply(socket, 507, "Can't save", b"AerOS could not create the file.");
    None
}

fn fail_file(upload: &Upload, socket: usize) {
    let _ = vfs::close(upload.descriptor);
    let _ = vfs::remove(upload.path.as_str(), false);
    reply(socket, 507, "Can't save", b"AerOS ran out of room for the file.");
}

/// Moves what has arrived into the file; true when the request is over.
fn receive_file(link: &mut Link, socket: usize, upload: &mut Upload, buffer: &mut [u8], last_data: &mut u64) -> bool {
    let started = crate::time::monotonic_nanoseconds();
    while upload.remaining > 0 {
        tcpnet::poll();
        let want = upload.remaining.min(buffer.len());
        let (read, hung_up) = tcpnet::with_tcp(|tcp, sink, _| (tcp.read(socket, &mut buffer[..want], sink), tcp.hung_up(socket)));
        let now = crate::time::monotonic_nanoseconds();
        match read {
            Ok(count) if count > 0 => {
                *last_data = now;
                if !matches!(vfs::write(upload.descriptor, &buffer[..count], true), Ok(n) if n == count) {
                    fail_file(upload, socket);
                    return true;
                }
                upload.remaining -= count;
            }
            Ok(_) | Err(crate::tcp::EAGAIN) => {
                if hung_up || now > *last_data + TIMEOUT_NS {
                    break;
                }
                return false;
            }
            Err(_) => break,
        }
        if now.saturating_sub(started) > UPLOAD_BUDGET_NS {
            return false;
        }
    }
    if upload.remaining > 0 {
        let _ = vfs::close(upload.descriptor);
        let _ = vfs::remove(upload.path.as_str(), false);
        link.status = "A file stopped half way";
        return true;
    }
    let _ = vfs::close(upload.descriptor);
    let name = upload.path.as_str().rsplit('/').next().unwrap_or("");
    link.status = "Got a file";
    crate::audit::record("PHONE", format_args!("received {} ({} bytes)", upload.path.as_str(), upload.size));
    let title = if upload.path.as_str().starts_with("/home/Pictures") { "Photo from your phone" } else { "File from your phone" };
    let mut body: crate::shell::Text<120> = crate::shell::Text::new();
    let _ = core::fmt::Write::write_fmt(&mut body, format_args!("{name} is in {}.", if title.starts_with("Photo") { "Pictures" } else { "Downloads" }));
    crate::notify::push(1, title, body.as_str());
    reply(socket, 200, "OK", b"Sent to AerOS.");
    true
}

fn reply(socket: usize, status: u16, reason: &str, body: &[u8]) {
    let mut head: crate::shell::Text<160> = crate::shell::Text::new();
    let _ = core::fmt::Write::write_fmt(
        &mut head,
        format_args!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        ),
    );
    tcpnet::with_tcp(|tcp, sink, now| {
        let _ = tcp.write(socket, head.as_str().as_bytes(), now, sink);
        let mut sent = 0;
        while sent < body.len() {
            match tcp.write(socket, &body[sent..], now, sink) {
                Ok(count) if count > 0 => sent += count,
                _ => break,
            }
        }
    });
}
